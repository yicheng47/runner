use std::path::{Path, PathBuf};

pub type StoreResult<T> = Result<T, &'static str>;
pub trait SecretStore: Send + Sync {
    fn get(&self, origin: &str) -> StoreResult<Option<Vec<u8>>>;
    fn put(&self, origin: &str, value: &[u8]) -> StoreResult<()>;
    fn delete(&self, origin: &str) -> StoreResult<()>;
}

pub struct OsStore {
    #[cfg(any(target_os = "macos", windows, test))]
    namespace: String,
    file: Option<FileStore>,
}
impl OsStore {
    pub fn new(root: &Path, debug: bool) -> Self {
        let store = Self::named(
            root,
            &format!("{}.remote", runner_core::app_paths::app_identifier(debug)),
        );
        #[cfg(any(target_os = "macos", windows))]
        let store = Self {
            file: debug.then(|| FileStore { root: root.into() }),
            ..store
        };
        store
    }
    fn named(_root: &Path, _namespace: &str) -> Self {
        Self {
            #[cfg(any(target_os = "macos", windows, test))]
            namespace: _namespace.into(),
            file: if cfg!(any(target_os = "macos", windows)) {
                None
            } else {
                Some(FileStore { root: _root.into() })
            },
        }
    }
}
#[cfg(target_os = "macos")]
impl OsStore {
    fn options(&self, origin: &str) -> security_framework::passwords::PasswordOptions {
        let mut options = security_framework::passwords::PasswordOptions::new_generic_password(
            &self.namespace,
            origin,
        );
        options.set_access_synchronized(Some(false));
        options.set_label("Runner remote access");
        options
    }
}
#[cfg(target_os = "macos")]
impl SecretStore for OsStore {
    fn get(&self, origin: &str) -> StoreResult<Option<Vec<u8>>> {
        if let Some(file) = &self.file {
            return file.get(origin);
        }
        match security_framework::passwords::generic_password(self.options(origin)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.code() == -25300 => Ok(None),
            Err(_) => Err("Keychain read failed"),
        }
    }
    fn put(&self, origin: &str, value: &[u8]) -> StoreResult<()> {
        if let Some(file) = &self.file {
            return file.put(origin, value);
        }
        security_framework::passwords::set_generic_password_options(value, self.options(origin))
            .map_err(|_| "Keychain write failed")
    }
    fn delete(&self, origin: &str) -> StoreResult<()> {
        if let Some(file) = &self.file {
            return file.delete(origin);
        }
        match security_framework::passwords::delete_generic_password_options(self.options(origin)) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()),
            Err(_) => Err("Keychain deletion failed"),
        }
    }
}
#[cfg(windows)]
impl OsStore {
    fn target(&self, origin: &str) -> Vec<u16> {
        format!("{}/{}", self.namespace, origin)
            .encode_utf16()
            .chain(Some(0))
            .collect()
    }
}
#[cfg(windows)]
impl SecretStore for OsStore {
    fn get(&self, origin: &str) -> StoreResult<Option<Vec<u8>>> {
        if let Some(file) = &self.file {
            return file.get(origin);
        }
        use windows_sys::Win32::{
            Foundation::{GetLastError, ERROR_NOT_FOUND},
            Security::Credentials::*,
        };
        let target = self.target(origin);
        let mut item = std::ptr::null_mut();
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut item) == 0 {
                return if GetLastError() == ERROR_NOT_FOUND {
                    Ok(None)
                } else {
                    Err("Credential Manager read failed")
                };
            }
            let bytes = if (*item).CredentialBlobSize == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(
                    (*item).CredentialBlob,
                    (*item).CredentialBlobSize as usize,
                )
                .to_vec()
            };
            CredFree(item.cast());
            Ok(Some(bytes))
        }
    }
    fn put(&self, origin: &str, value: &[u8]) -> StoreResult<()> {
        if let Some(file) = &self.file {
            return file.put(origin, value);
        }
        use windows_sys::Win32::Security::Credentials::*;
        let mut target = self.target(origin);
        let item = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: value.len() as u32,
            CredentialBlob: value.as_ptr().cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        if unsafe { CredWriteW(&item, 0) } == 0 {
            Err("Credential Manager write failed")
        } else {
            Ok(())
        }
    }
    fn delete(&self, origin: &str) -> StoreResult<()> {
        if let Some(file) = &self.file {
            return file.delete(origin);
        }
        use windows_sys::Win32::{
            Foundation::{GetLastError, ERROR_NOT_FOUND},
            Security::Credentials::*,
        };
        if unsafe { CredDeleteW(self.target(origin).as_ptr(), CRED_TYPE_GENERIC, 0) } != 0
            || unsafe { GetLastError() } == ERROR_NOT_FOUND
        {
            Ok(())
        } else {
            Err("Credential Manager deletion failed")
        }
    }
}

struct FileStore {
    root: PathBuf,
}
impl FileStore {
    fn path(&self, name: &str) -> PathBuf {
        use sha2::{Digest, Sha256};
        let filename = match name {
            IDENTITY_NAME => "remote-identity.json".into(),
            CLIENT_KEYS_NAME => "remote-client-keys.json".into(),
            _ => format!(
                "remote-credential-{:x}.json",
                Sha256::digest(name.as_bytes())
            ),
        };
        self.root.join(filename)
    }
}
#[cfg(unix)]
impl FileStore {
    fn validate_root(&self) -> StoreResult<bool> {
        use std::os::unix::fs::MetadataExt;
        let directory = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.root)
        {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err("Secret directory metadata failed"),
        };
        let meta = directory
            .metadata()
            .map_err(|_| "Secret directory metadata failed")?;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o002 != 0 {
            return Err("Secret directory must be owned by this user and not writable by others");
        }
        if meta.mode() & 0o020 != 0 {
            // Daemon boot may have created this user-owned root under umask 002.
            directory
                .set_permissions(std::fs::Permissions::from_mode(meta.mode() & !0o022))
                .map_err(|_| "Secret directory permission repair failed")?;
        }
        Ok(true)
    }
}
#[cfg(windows)]
fn strip_windows_trailing_separators(path: &Path) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path.to_path_buf();
    };
    let trimmed = raw.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return path.to_path_buf();
    }
    let drive_prefix = trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed);
    if drive_prefix.len() == 2
        && drive_prefix.as_bytes()[0].is_ascii_alphabetic()
        && drive_prefix.as_bytes()[1] == b':'
    {
        return PathBuf::from(format!(r"{trimmed}\"));
    }
    PathBuf::from(trimmed)
}
#[cfg(windows)]
impl FileStore {
    fn validate_root(&self) -> StoreResult<bool> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        // Strip trailing separators so Win32 opens the leaf reparse point itself
        // instead of traversing through a junction/symlink before checking attributes.
        let root = strip_windows_trailing_separators(&self.root);
        let directory = match std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&root)
        {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err("Secret directory metadata failed"),
        };
        let meta = directory
            .metadata()
            .map_err(|_| "Secret directory metadata failed")?;
        let attrs = meta.file_attributes();
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("Secret directory must not be a symlink or reparse point");
        }
        if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err("Secret directory must be a directory");
        }
        Ok(true)
    }

    fn validate_existing_file(path: &Path) -> StoreResult<()> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        let entry = match std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(entry) => entry,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err("Secret file metadata failed"),
        };
        let meta = entry
            .metadata()
            .map_err(|_| "Secret file metadata failed")?;
        let attrs = meta.file_attributes();
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("Secret file must not be a symlink or reparse point");
        }
        if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err("Secret file must be a regular file");
        }
        Ok(())
    }
}
#[cfg(windows)]
impl SecretStore for FileStore {
    fn get(&self, origin: &str) -> StoreResult<Option<Vec<u8>>> {
        use std::io::Read;
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileType, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_TYPE_DISK,
        };

        if !self.validate_root()? {
            return Ok(None);
        }
        let path = self.path(origin);
        let mut file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => {
                Self::validate_existing_file(&path)?;
                return Err("Secret file read failed");
            }
        };
        let meta = file.metadata().map_err(|_| "Secret file metadata failed")?;
        let attrs = meta.file_attributes();
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("Secret file must not be a symlink or reparse point");
        }
        if attrs & FILE_ATTRIBUTE_DIRECTORY != 0
            || unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
        {
            return Err("Secret file must be a regular file");
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|_| "Secret file read failed")?;
        Ok(Some(bytes))
    }

    fn put(&self, origin: &str, value: &[u8]) -> StoreResult<()> {
        use std::io::Write;
        if !self.validate_root()? {
            std::fs::create_dir_all(&self.root).map_err(|_| "Secret directory creation failed")?;
            if !self.validate_root()? {
                return Err("Secret directory metadata failed");
            }
        }
        let path = self.path(origin);
        Self::validate_existing_file(&path)?;
        let mut file = tempfile::Builder::new()
            .tempfile_in(&self.root)
            .map_err(|_| "Secret file creation failed")?;
        file.write_all(value)
            .map_err(|_| "Secret file write failed")?;
        file.as_file()
            .sync_all()
            .map_err(|_| "Secret file sync failed")?;
        file.persist(&path)
            .map_err(|_| "Secret file replacement failed")?;
        Ok(())
    }

    fn delete(&self, origin: &str) -> StoreResult<()> {
        if !self.validate_root()? {
            return Ok(());
        }
        let path = self.path(origin);
        Self::validate_existing_file(&path)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("Secret file deletion failed"),
        }
    }
}
#[cfg(unix)]
impl SecretStore for FileStore {
    fn get(&self, origin: &str) -> StoreResult<Option<Vec<u8>>> {
        use std::os::unix::fs::MetadataExt;
        if !self.validate_root()? {
            return Ok(None);
        }
        let path = self.path(origin);
        let mut file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("Secret file read failed"),
        };
        let meta = file.metadata().map_err(|_| "Secret file metadata failed")?;
        if !meta.is_file() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
            return Err("Secret file must be owned by this user with mode 0600");
        }
        use std::io::Read;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|_| "Secret file read failed")?;
        Ok(Some(bytes))
    }
    fn put(&self, origin: &str, value: &[u8]) -> StoreResult<()> {
        use std::io::Write;
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)
            .map_err(|_| "Secret directory creation failed")?;
        self.validate_root()?;
        let mut file = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o600))
            .tempfile_in(&self.root)
            .map_err(|_| "Secret file creation failed")?;
        file.write_all(value)
            .map_err(|_| "Secret file write failed")?;
        file.as_file()
            .sync_all()
            .map_err(|_| "Secret file sync failed")?;
        file.persist(self.path(origin))
            .map_err(|_| "Secret file replacement failed")?;
        Ok(())
    }
    fn delete(&self, origin: &str) -> StoreResult<()> {
        if !self.validate_root()? {
            return Ok(());
        }
        match std::fs::remove_file(self.path(origin)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("Secret file deletion failed"),
        }
    }
}
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

#[cfg(not(any(target_os = "macos", windows)))]
impl SecretStore for OsStore {
    fn get(&self, origin: &str) -> StoreResult<Option<Vec<u8>>> {
        self.file.as_ref().unwrap().get(origin)
    }
    fn put(&self, origin: &str, value: &[u8]) -> StoreResult<()> {
        self.file.as_ref().unwrap().put(origin, value)
    }
    fn delete(&self, origin: &str) -> StoreResult<()> {
        self.file.as_ref().unwrap().delete(origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn os_store_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let namespace = format!("com.wycstudios.runner.remote.test.{}", uuid::Uuid::new_v4());
        let store = OsStore::named(root.path(), &namespace);
        let origin = "https://store-test.invalid";
        struct Cleanup<'a>(&'a OsStore, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete(self.1);
            }
        }
        let _cleanup = Cleanup(&store, origin);
        assert!(store.get(origin).unwrap().is_none());
        let value = br#"{"v":1,"key":"test-key","credential":"test-only-credential"}"#;
        store
            .put(origin, value)
            .expect("OS secret store must be reachable; do not skip this check");
        assert_eq!(
            store.get(origin).unwrap().as_deref(),
            Some(value.as_slice())
        );
        store.put(origin, b"replacement").unwrap();
        assert_eq!(store.get(origin).unwrap(), Some(b"replacement".to_vec()));
        store.delete(origin).unwrap();
        assert!(store.get(origin).unwrap().is_none());
    }
    #[test]
    fn identity_os_store_round_trip_and_enrollment_deletion_are_independent() {
        let root = tempfile::tempdir().unwrap();
        let namespace = format!("com.wycstudios.runner.remote.test.{}", uuid::Uuid::new_v4());
        let store = OsStore::named(root.path(), &namespace);
        struct Cleanup<'a>(&'a OsStore);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete(IDENTITY_NAME);
                let _ = self.0.delete("https://identity-test.invalid");
            }
        }
        let _cleanup = Cleanup(&store);
        let mut identity = Identity::generate().unwrap();
        identity.pin = Some(runner_core::remote::Secret("001234".into()));
        identity.save(&store).unwrap();
        store
            .put(
                "https://identity-test.invalid",
                br#"{"v":2,"credential":"test"}"#,
            )
            .unwrap();
        store.delete("https://identity-test.invalid").unwrap();
        let restored = Identity::load(&store).unwrap().unwrap();
        assert_eq!(
            restored.host_key().unwrap().public,
            identity.host_key().unwrap().public
        );
        assert_eq!(restored.pin.as_ref().unwrap().0, "001234");
        assert!(!format!("{restored:?}").contains("001234"));
        assert!(!format!("{restored:?}").contains(&identity.key.0));
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(root.path().join("remote-identity.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert!(!root.path().join("remote-secrets.json").exists());
        }
    }
    #[test]
    fn upgrade_adopts_legacy_only_v1_key_verifies_and_rewrites_enrollment() {
        let store = MemoryStore::default();
        let legacy = Identity::generate().unwrap();
        let legacy_fp = runner_core::remote::fingerprint(&legacy.host_key().unwrap().public);
        let origin = "https://upgrade-test.invalid";
        store
            .put(
                origin,
                &serde_json::to_vec(&Secrets {
                    v: 1,
                    key: Some(legacy.key.clone()),
                    credential: runner_core::remote::Secret(format!("rhc_{}", "x".repeat(43))),
                })
                .unwrap(),
            )
            .unwrap();
        let (identity, enrollment) = restore(&store, Some(origin), Some(&legacy_fp)).unwrap();
        assert_eq!(
            identity.unwrap().host_key().unwrap().public,
            legacy.host_key().unwrap().public
        );
        assert_eq!(enrollment.unwrap().v, 2);
        let value: serde_json::Value =
            serde_json::from_slice(&store.get(origin).unwrap().unwrap()).unwrap();
        assert!(value.get("key").is_none());
        let (again, _) = restore(&store, Some(origin), Some(&legacy_fp)).unwrap();
        assert_eq!(again.unwrap().key.0, legacy.key.0);
    }

    #[test]
    fn upgrade_with_matching_identity_and_v1_key_preserves_pin_and_rewrites_enrollment() {
        let store = MemoryStore::default();
        let mut existing = Identity::generate().unwrap();
        existing.pin = Some(runner_core::remote::Secret("042819".into()));
        let fp = runner_core::remote::fingerprint(&existing.host_key().unwrap().public);
        existing.save(&store).unwrap();
        let origin = "https://upgrade-matching.invalid";
        store
            .put(
                origin,
                &serde_json::to_vec(&Secrets {
                    v: 1,
                    key: Some(existing.key.clone()),
                    credential: runner_core::remote::Secret(format!("rhc_{}", "m".repeat(43))),
                })
                .unwrap(),
            )
            .unwrap();
        let (identity, enrollment) = restore(&store, Some(origin), Some(&fp)).unwrap();
        let restored = identity.unwrap();
        assert_eq!(
            restored.host_key().unwrap().public,
            existing.host_key().unwrap().public
        );
        assert_eq!(restored.pin.as_ref().unwrap().0, "042819");
        assert_eq!(enrollment.unwrap().v, 2);
        let value: serde_json::Value =
            serde_json::from_slice(&store.get(origin).unwrap().unwrap()).unwrap();
        assert!(value.get("key").is_none());
    }

    #[test]
    fn interrupted_legacy_adoption_preserves_v1_secret_and_finishes_on_retry() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct InterruptStore {
            memory: MemoryStore,
            fail_origin_put: AtomicBool,
        }
        impl SecretStore for InterruptStore {
            fn get(&self, name: &str) -> StoreResult<Option<Vec<u8>>> {
                self.memory.get(name)
            }
            fn put(&self, name: &str, value: &[u8]) -> StoreResult<()> {
                if name != IDENTITY_NAME && self.fail_origin_put.load(Ordering::SeqCst) {
                    return Err("simulated origin write failure");
                }
                self.memory.put(name, value)
            }
            fn delete(&self, name: &str) -> StoreResult<()> {
                self.memory.delete(name)
            }
        }

        let origin = "https://upgrade-retry.invalid";
        let legacy = Identity::generate().unwrap();
        let fp = runner_core::remote::fingerprint(&legacy.host_key().unwrap().public);
        let v1_bytes = serde_json::to_vec(&Secrets {
            v: 1,
            key: Some(legacy.key.clone()),
            credential: runner_core::remote::Secret(format!("rhc_{}", "r".repeat(43))),
        })
        .unwrap();

        // 1. Interrupted v2 rewrite after host-identity save completes cleanly on retry.
        let store = InterruptStore {
            memory: MemoryStore::default(),
            fail_origin_put: AtomicBool::new(true),
        };
        store.memory.put(origin, &v1_bytes).unwrap();
        let err = restore(&store, Some(origin), Some(&fp)).unwrap_err();
        assert_eq!(err, RestoreError::Store("simulated origin write failure"));
        // Both host-identity and v1 secret exist and match; retry finishes v2 rewrite cleanly.
        assert_eq!(store.memory.get(origin).unwrap().unwrap(), v1_bytes);
        assert_eq!(
            Identity::load(&store.memory).unwrap().unwrap().key.0,
            legacy.key.0
        );
        store.fail_origin_put.store(false, Ordering::SeqCst);
        let (restored, enrollment) = restore(&store, Some(origin), Some(&fp)).unwrap();
        assert_eq!(restored.unwrap().key.0, legacy.key.0);
        assert_eq!(enrollment.unwrap().v, 2);
        let value: serde_json::Value =
            serde_json::from_slice(&store.memory.get(origin).unwrap().unwrap()).unwrap();
        assert!(value.get("key").is_none());

        // 2. Mismatched read-back right after saving host-identity aborts before v2 rewrite.
        struct BadReadbackStore {
            memory: MemoryStore,
            identity_gets: std::sync::atomic::AtomicUsize,
        }
        impl SecretStore for BadReadbackStore {
            fn get(&self, name: &str) -> StoreResult<Option<Vec<u8>>> {
                if name == IDENTITY_NAME {
                    let n = self.identity_gets.fetch_add(1, Ordering::SeqCst);
                    if n == 1 {
                        let wrong = Identity::generate().unwrap();
                        return Ok(Some(serde_json::to_vec(&wrong).unwrap()));
                    }
                }
                self.memory.get(name)
            }
            fn put(&self, name: &str, value: &[u8]) -> StoreResult<()> {
                self.memory.put(name, value)
            }
            fn delete(&self, name: &str) -> StoreResult<()> {
                self.memory.delete(name)
            }
        }
        let bad_rb = BadReadbackStore {
            memory: MemoryStore::default(),
            identity_gets: std::sync::atomic::AtomicUsize::new(0),
        };
        bad_rb.memory.put(origin, &v1_bytes).unwrap();
        let err = restore(&bad_rb, Some(origin), Some(&fp)).unwrap_err();
        assert!(matches!(err, RestoreError::Recovery(_)));
        assert_eq!(bad_rb.memory.get(origin).unwrap().unwrap(), v1_bytes);
    }

    #[test]
    fn conflicting_keys_or_mismatched_fingerprint_perform_zero_writes_or_deletes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct CountingStore {
            memory: MemoryStore,
            puts: AtomicUsize,
            deletes: AtomicUsize,
        }
        impl CountingStore {
            fn new() -> Self {
                Self {
                    memory: MemoryStore::default(),
                    puts: AtomicUsize::new(0),
                    deletes: AtomicUsize::new(0),
                }
            }
            fn writes(&self) -> usize {
                self.puts.load(Ordering::SeqCst) + self.deletes.load(Ordering::SeqCst)
            }
        }
        impl SecretStore for CountingStore {
            fn get(&self, name: &str) -> StoreResult<Option<Vec<u8>>> {
                self.memory.get(name)
            }
            fn put(&self, name: &str, value: &[u8]) -> StoreResult<()> {
                self.puts.fetch_add(1, Ordering::SeqCst);
                self.memory.put(name, value)
            }
            fn delete(&self, name: &str) -> StoreResult<()> {
                self.deletes.fetch_add(1, Ordering::SeqCst);
                self.memory.delete(name)
            }
        }

        let origin = "https://conflict-test.invalid";
        let id_a = Identity::generate().unwrap();
        let id_b = Identity::generate().unwrap();
        let fp_a = runner_core::remote::fingerprint(&id_a.host_key().unwrap().public);
        let fp_b = runner_core::remote::fingerprint(&id_b.host_key().unwrap().public);
        let fp_c = runner_core::remote::fingerprint(
            &Identity::generate().unwrap().host_key().unwrap().public,
        );

        // 1. Conflicting host-identity (A) and v1 key (B): with no saved fp, with fp matching A,
        //    and with fp matching ONLY v1 key B. Never prefer either storage location.
        for saved_fp in [None, Some(fp_a.as_str()), Some(fp_b.as_str())] {
            let store = CountingStore::new();
            let id_bytes = serde_json::to_vec(&id_a).unwrap();
            let v1_bytes = serde_json::to_vec(&Secrets {
                v: 1,
                key: Some(id_b.key.clone()),
                credential: runner_core::remote::Secret(format!("rhc_{}", "c".repeat(43))),
            })
            .unwrap();
            store.memory.put(IDENTITY_NAME, &id_bytes).unwrap();
            store.memory.put(origin, &v1_bytes).unwrap();
            for _ in 0..2 {
                let err = restore(&store, Some(origin), saved_fp).unwrap_err();
                assert!(matches!(err, RestoreError::Recovery(_)));
                assert_eq!(store.writes(), 0);
                assert_eq!(store.memory.get(IDENTITY_NAME).unwrap().unwrap(), id_bytes);
                assert_eq!(store.memory.get(origin).unwrap().unwrap(), v1_bytes);
            }
        }

        // 2. Saved fingerprint disagrees with the only key (v1-only, v2+identity, identity-only).
        {
            let store = CountingStore::new();
            let v1_bytes = serde_json::to_vec(&Secrets {
                v: 1,
                key: Some(id_a.key.clone()),
                credential: runner_core::remote::Secret(format!("rhc_{}", "d".repeat(43))),
            })
            .unwrap();
            store.memory.put(origin, &v1_bytes).unwrap();
            for _ in 0..2 {
                let err = restore(&store, Some(origin), Some(&fp_c)).unwrap_err();
                assert!(matches!(err, RestoreError::Recovery(_)));
                assert_eq!(store.writes(), 0);
                assert!(store.memory.get(IDENTITY_NAME).unwrap().is_none());
                assert_eq!(store.memory.get(origin).unwrap().unwrap(), v1_bytes);
            }
        }
        {
            let store = CountingStore::new();
            let id_bytes = serde_json::to_vec(&id_a).unwrap();
            let v2_bytes = serde_json::to_vec(&Secrets {
                v: 2,
                key: None,
                credential: runner_core::remote::Secret(format!("rhc_{}", "e".repeat(43))),
            })
            .unwrap();
            store.memory.put(IDENTITY_NAME, &id_bytes).unwrap();
            store.memory.put(origin, &v2_bytes).unwrap();
            for _ in 0..2 {
                let err = restore(&store, Some(origin), Some(&fp_c)).unwrap_err();
                assert!(matches!(err, RestoreError::Recovery(_)));
                assert_eq!(store.writes(), 0);
                assert_eq!(store.memory.get(IDENTITY_NAME).unwrap().unwrap(), id_bytes);
                assert_eq!(store.memory.get(origin).unwrap().unwrap(), v2_bytes);
            }
        }
        {
            let store = CountingStore::new();
            let id_bytes = serde_json::to_vec(&id_a).unwrap();
            store.memory.put(IDENTITY_NAME, &id_bytes).unwrap();
            for _ in 0..2 {
                let err = restore(&store, None, Some(&fp_c)).unwrap_err();
                assert!(matches!(err, RestoreError::Recovery(_)));
                assert_eq!(store.writes(), 0);
                assert_eq!(store.memory.get(IDENTITY_NAME).unwrap().unwrap(), id_bytes);
            }
        }
    }
    #[test]
    fn os_store_identity_migration_restart_and_reset_cleanup_marker_round_trip() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let ns_primary = format!("com.wycstudios.runner.remote.test.{}", uuid::Uuid::new_v4());
        let ns_legacy = format!("com.wycstudios.runner.remote.test.{}", uuid::Uuid::new_v4());
        let origin = "https://os-store-upgrade-test.invalid";

        struct Cleanup<'a>(&'a OsStore, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete(IDENTITY_NAME);
                let _ = self.0.delete(CLIENT_KEYS_NAME);
                let _ = self.0.delete(self.1);
            }
        }

        // 1. Missing read, first write, restart reread, reset cleanup marker, and denied read wrapper.
        let store_a = OsStore::named(root_a.path(), &ns_primary);
        let _cleanup_a = Cleanup(&store_a, origin);
        let (missing_id, missing_sec) = restore(&store_a, None, None).unwrap();
        assert!(missing_id.is_none() && missing_sec.is_none());
        assert_eq!(
            Identity::check_reset_cleanup_marker(&store_a),
            ResetCleanupMarker::Clear
        );

        let created = Identity::load_or_create(&store_a)
            .expect("isolated test-namespace OS store write must succeed");
        let restart_a = OsStore::named(root_a.path(), &ns_primary);
        let reloaded = Identity::load_or_create(&restart_a).unwrap();
        assert_eq!(
            reloaded.host_key().unwrap().public,
            created.host_key().unwrap().public
        );

        // Save reset_cleanup_pending = true and verify across fresh OsStore handle (restart).
        let mut pending_reset = Identity::generate().unwrap();
        pending_reset.reset_cleanup_pending = true;
        pending_reset.save(&store_a).unwrap();
        let restart_pending = OsStore::named(root_a.path(), &ns_primary);
        assert_eq!(
            Identity::check_reset_cleanup_marker(&restart_pending),
            ResetCleanupMarker::Pending
        );
        let (restored_pending, restored_enrollment) =
            restore(&restart_pending, Some(origin), None).unwrap();
        assert!(restored_pending.unwrap().reset_cleanup_pending);
        assert!(restored_enrollment.is_none());

        // Clear marker and verify Clean across restart.
        pending_reset.reset_cleanup_pending = false;
        pending_reset.save(&restart_pending).unwrap();
        let restart_clear = OsStore::named(root_a.path(), &ns_primary);
        assert_eq!(
            Identity::check_reset_cleanup_marker(&restart_clear),
            ResetCleanupMarker::Clear
        );

        // Denied/locked OS store read must return Store error + Inconclusive without overwriting real item.
        struct DeniedReadStore<'a>(&'a OsStore);
        impl SecretStore for DeniedReadStore<'_> {
            fn get(&self, _origin: &str) -> StoreResult<Option<Vec<u8>>> {
                Err("OS credential store locked or denied")
            }
            fn put(&self, origin: &str, value: &[u8]) -> StoreResult<()> {
                self.0.put(origin, value)
            }
            fn delete(&self, origin: &str) -> StoreResult<()> {
                self.0.delete(origin)
            }
        }
        let denied = DeniedReadStore(&store_a);
        assert_eq!(
            restore(&denied, None, None).unwrap_err(),
            RestoreError::Store("OS credential store locked or denied")
        );
        assert_eq!(
            Identity::check_reset_cleanup_marker(&denied),
            ResetCleanupMarker::Inconclusive("OS credential store locked or denied")
        );
        assert_eq!(
            Identity::load(&restart_clear)
                .unwrap()
                .unwrap()
                .host_key()
                .unwrap()
                .public,
            pending_reset.host_key().unwrap().public
        );

        // 2. Legacy v1 Relay enrollment adoption on real OS store adapter + restart verification.
        let store_b = OsStore::named(root_b.path(), &ns_legacy);
        let _cleanup_b = Cleanup(&store_b, origin);
        let legacy = Identity::generate().unwrap();
        let legacy_fp = runner_core::remote::fingerprint(&legacy.host_key().unwrap().public);
        store_b
            .put(
                origin,
                &serde_json::to_vec(&Secrets {
                    v: 1,
                    key: Some(legacy.key.clone()),
                    credential: runner_core::remote::Secret(format!("rhc_{}", "k".repeat(43))),
                })
                .unwrap(),
            )
            .unwrap();
        let (adopted, enrollment) = restore(&store_b, Some(origin), Some(&legacy_fp)).unwrap();
        assert_eq!(
            adopted.unwrap().host_key().unwrap().public,
            legacy.host_key().unwrap().public
        );
        assert_eq!(enrollment.unwrap().v, 2);

        let restart_b = OsStore::named(root_b.path(), &ns_legacy);
        let (again, enrollment_again) =
            restore(&restart_b, Some(origin), Some(&legacy_fp)).unwrap();
        assert_eq!(
            again.unwrap().host_key().unwrap().public,
            legacy.host_key().unwrap().public
        );
        assert_eq!(enrollment_again.unwrap().v, 2);
        let raw_origin: serde_json::Value =
            serde_json::from_slice(&restart_b.get(origin).unwrap().unwrap()).unwrap();
        assert!(raw_origin.get("key").is_none());
    }

    #[test]
    fn dev_store_names_are_separate() {
        assert_ne!(
            OsStore::new(Path::new("unused"), true).namespace,
            OsStore::new(Path::new("unused"), false).namespace
        );
    }

    #[test]
    fn load_or_create_creates_once_and_never_replaces_failed_loads() {
        let store = MemoryStore::default();
        let created = Identity::load_or_create(&store).unwrap();
        let again = Identity::load_or_create(&store).unwrap();
        assert_eq!(
            created.host_key().unwrap().public,
            again.host_key().unwrap().public
        );

        for corrupt in [
            b"not-json".as_slice(),
            br#"{"v":2,"key":"AAAA","pin":null}"#.as_slice(),
            br#"{"v":1,"key":"bad-key","pin":null}"#.as_slice(),
        ] {
            let store = MemoryStore::default();
            store.put(IDENTITY_NAME, corrupt).unwrap();
            assert!(Identity::load_or_create(&store).is_err());
            assert_eq!(store.get(IDENTITY_NAME).unwrap().as_deref(), Some(corrupt));
        }

        struct FailingGetStore(std::sync::atomic::AtomicBool);
        impl SecretStore for FailingGetStore {
            fn get(&self, _origin: &str) -> StoreResult<Option<Vec<u8>>> {
                Err("Keychain read failed")
            }
            fn put(&self, _origin: &str, _value: &[u8]) -> StoreResult<()> {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
            fn delete(&self, _origin: &str) -> StoreResult<()> {
                Ok(())
            }
        }
        let failing = FailingGetStore(std::sync::atomic::AtomicBool::new(false));
        assert_eq!(
            Identity::load_or_create(&failing).unwrap_err(),
            "Keychain read failed"
        );
        assert!(!failing.0.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn reset_pending_file_decouples_unreadable_identity_from_pending_reset_checks() {
        let root = tempfile::tempdir().unwrap();
        let id = Identity::generate().unwrap();
        let fp = runner_core::remote::fingerprint(&id.host_key().unwrap().public);

        // Absent local marker is Clear without touching any SecretStore.
        assert_eq!(
            check_reset_pending_file(root.path()),
            ResetCleanupMarker::Clear
        );

        // Present local marker blocks preflight as Pending.
        let marker = ResetPendingFile {
            v: 1,
            replacement_fingerprint: fp,
        };
        marker.save(root.path()).unwrap();
        assert_eq!(
            ResetPendingFile::load_checked(root.path()).unwrap(),
            Some(marker.clone())
        );
        assert_eq!(
            check_reset_pending_file(root.path()),
            ResetCleanupMarker::Pending
        );

        // Corrupt local marker fails closed as Inconclusive.
        std::fs::write(ResetPendingFile::path(root.path()), b"{bad").unwrap();
        assert!(matches!(
            check_reset_pending_file(root.path()),
            ResetCleanupMarker::Inconclusive(_)
        ));

        ResetPendingFile::delete(root.path()).unwrap();
        assert!(ResetPendingFile::load_checked(root.path())
            .unwrap()
            .is_none());
        assert_eq!(
            check_reset_pending_file(root.path()),
            ResetCleanupMarker::Clear
        );

        // On Unix, a real directory open/sync failure after rename must propagate instead of
        // silently reporting success.
        #[cfg(unix)]
        {
            let dir = root.path().join("sync-fail");
            std::fs::create_dir(&dir).unwrap();
            struct RestoreDirMode(PathBuf);
            impl Drop for RestoreDirMode {
                fn drop(&mut self) {
                    let _ =
                        std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
                }
            }
            let _restore = RestoreDirMode(dir.clone());
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o300)).unwrap();
            let err = marker.save(&dir).unwrap_err();
            assert_eq!(err, "Could not sync remote reset state directory");
            let _ = ResetPendingFile::delete(&dir);
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert!(ResetPendingFile::load_checked(&dir).unwrap().is_none());
        }
    }
}

#[derive(Default)]
pub struct MemoryStore(std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>);
impl SecretStore for MemoryStore {
    fn get(&self, origin: &str) -> StoreResult<Option<Vec<u8>>> {
        Ok(self
            .0
            .lock()
            .map_err(|_| "Secret store lock failed")?
            .get(origin)
            .cloned())
    }
    fn put(&self, origin: &str, value: &[u8]) -> StoreResult<()> {
        self.0
            .lock()
            .map_err(|_| "Secret store lock failed")?
            .insert(origin.into(), value.into());
        Ok(())
    }
    fn delete(&self, origin: &str) -> StoreResult<()> {
        self.0
            .lock()
            .map_err(|_| "Secret store lock failed")?
            .remove(origin);
        Ok(())
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Secrets {
    pub v: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<runner_core::remote::Secret>,
    pub credential: runner_core::remote::Secret,
}
impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

pub const IDENTITY_NAME: &str = "host-identity";
pub const RESET_PENDING_FILE: &str = "remote-reset-pending.json";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ResetPendingFile {
    pub v: u8,
    pub replacement_fingerprint: String,
}

impl ResetPendingFile {
    pub fn path(root: &Path) -> PathBuf {
        root.join(RESET_PENDING_FILE)
    }

    pub fn load_checked(root: &Path) -> StoreResult<Option<Self>> {
        let path = Self::path(root);
        let bytes = Self::read_regular_file(&path)?;
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        let parsed: Self =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid remote reset state")?;
        if parsed.v != 1 || !runner_core::remote::valid_fingerprint(&parsed.replacement_fingerprint)
        {
            return Err("Invalid remote reset state");
        }
        Ok(Some(parsed))
    }

    #[cfg(unix)]
    fn read_regular_file(path: &Path) -> StoreResult<Option<Vec<u8>>> {
        use std::io::Read;
        let mut file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("Could not read remote reset state"),
        };
        let meta = file
            .metadata()
            .map_err(|_| "Could not read remote reset state")?;
        if !meta.is_file() {
            return Err("Invalid remote reset state");
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|_| "Could not read remote reset state")?;
        Ok(Some(bytes))
    }

    #[cfg(windows)]
    fn read_regular_file(path: &Path) -> StoreResult<Option<Vec<u8>>> {
        use std::io::Read;
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileType, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_TYPE_DISK,
        };
        let mut file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("Could not read remote reset state"),
        };
        let meta = file
            .metadata()
            .map_err(|_| "Could not read remote reset state")?;
        let attrs = meta.file_attributes();
        if attrs & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0
            || unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
        {
            return Err("Invalid remote reset state");
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|_| "Could not read remote reset state")?;
        Ok(Some(bytes))
    }

    #[cfg(unix)]
    fn sync_dir(root: &Path) -> StoreResult<()> {
        let dir = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(root)
            .map_err(|_| "Could not sync remote reset state directory")?;
        dir.sync_all()
            .map_err(|_| "Could not sync remote reset state directory")
    }

    pub fn save(&self, root: &Path) -> StoreResult<()> {
        use std::io::Write;
        if self.v != 1 || !runner_core::remote::valid_fingerprint(&self.replacement_fingerprint) {
            return Err("Invalid remote reset state");
        }
        std::fs::create_dir_all(root).map_err(|_| "Could not create remote config directory")?;
        let builder = tempfile::Builder::new();
        #[cfg(unix)]
        let builder = {
            let mut builder = builder;
            builder.permissions(std::fs::Permissions::from_mode(0o600));
            builder
        };
        let mut file = builder
            .tempfile_in(root)
            .map_err(|_| "Could not create remote reset state file")?;
        serde_json::to_writer(&mut file, self)
            .map_err(|_| "Could not encode remote reset state")?;
        file.flush()
            .map_err(|_| "Could not write remote reset state")?;
        file.as_file()
            .sync_all()
            .map_err(|_| "Could not sync remote reset state")?;
        let path = Self::path(root);
        let mut attempts = if cfg!(windows) { 50 } else { 1 };
        loop {
            attempts -= 1;
            match file.persist(&path) {
                Ok(_) => {
                    #[cfg(unix)]
                    Self::sync_dir(root)?;
                    return Ok(());
                }
                Err(error) if attempts > 0 => {
                    file = error.file;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return Err("Could not save remote reset state"),
            }
        }
    }

    pub fn delete(root: &Path) -> StoreResult<()> {
        let path = Self::path(root);
        let mut attempts = if cfg!(windows) { 50 } else { 1 };
        loop {
            attempts -= 1;
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    Self::sync_dir(root)?;
                    return Ok(());
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) if attempts > 0 => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return Err("Could not remove remote reset state"),
            }
        }
    }
}

/// Preflight guard for independent outbound client operations.
///
/// Inspects only the durable local `remote-reset-pending.json` marker so optional `host-identity`
/// I/O (including slow or prompted OS secret-store reads) never enters the saved-client critical
/// path. `ResetIdentity` durably persists this marker before replacing `host-identity` and removes
/// it only after clearing `host-identity.reset_cleanup_pending`; `remote::run` still checks the
/// secret flag itself and drives pending cleanup on startup.
pub fn check_reset_pending_file(root: &Path) -> ResetCleanupMarker {
    match ResetPendingFile::load_checked(root) {
        Ok(Some(_)) => ResetCleanupMarker::Pending,
        Ok(None) => ResetCleanupMarker::Clear,
        Err(err) => ResetCleanupMarker::Inconclusive(err),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreError {
    /// OS secret-store or file I/O failure (e.g., locked Keychain).
    Store(&'static str),
    /// Continuity conflict, fingerprint mismatch, corrupt record, or missing prior host key.
    Recovery(&'static str),
}
impl RestoreError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Store(message) | Self::Recovery(message) => message,
        }
    }
}
impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Identity {
    pub v: u8,
    pub key: runner_core::remote::Secret,
    pub pin: Option<runner_core::remote::Secret>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_cleanup_pending: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetCleanupMarker {
    Pending,
    Clear,
    Inconclusive(&'static str),
}

impl Identity {
    pub fn generate() -> StoreResult<Self> {
        let key = runner_core::remote::HostKey::generate()
            .map_err(|_| "Could not generate a host key")?;
        Ok(Self {
            v: 1,
            key: runner_core::remote::Secret(runner_core::remote::encode_key(&key.private)),
            pin: None,
            reset_cleanup_pending: false,
        })
    }
    pub fn host_key(&self) -> StoreResult<runner_core::remote::HostKey> {
        runner_core::remote::HostKey::from_private(&self.key.0)
    }
    pub fn load_checked(store: &dyn SecretStore) -> Result<Option<Self>, RestoreError> {
        store
            .get(IDENTITY_NAME)
            .map_err(RestoreError::Store)?
            .map(|bytes| {
                let identity: Self = serde_json::from_slice(&bytes)
                    .map_err(|_| RestoreError::Recovery("Invalid host identity"))?;
                if identity.v != 1 {
                    return Err(RestoreError::Recovery("Invalid host identity version"));
                }
                identity.host_key().map_err(RestoreError::Recovery)?;
                Ok(identity)
            })
            .transpose()
    }
    pub fn load(store: &dyn SecretStore) -> StoreResult<Option<Self>> {
        Self::load_checked(store).map_err(|error| error.message())
    }
    /// Inspects `reset_cleanup_pending` independently of validating the host private key or
    /// version, distinguishing confirmed absence (`Clear`) from a pending reset (`Pending`) and
    /// an unreadable/corrupt record (`Inconclusive`).
    pub fn check_reset_cleanup_marker(store: &dyn SecretStore) -> ResetCleanupMarker {
        match store.get(IDENTITY_NAME) {
            Err(err) => ResetCleanupMarker::Inconclusive(err),
            Ok(None) => ResetCleanupMarker::Clear,
            Ok(Some(bytes)) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
                Ok(serde_json::Value::Object(map)) => match map.get("reset_cleanup_pending") {
                    Some(serde_json::Value::Bool(true)) => ResetCleanupMarker::Pending,
                    Some(serde_json::Value::Bool(false)) | None => ResetCleanupMarker::Clear,
                    Some(_) => {
                        ResetCleanupMarker::Inconclusive("Could not read host identity reset state")
                    }
                },
                _ => ResetCleanupMarker::Inconclusive("Could not read host identity reset state"),
            },
        }
    }
    /// Returns the existing host identity, or creates and saves one only when no
    /// identity is stored (`Ok(None)`). Any load error is surfaced and never replaced.
    pub fn load_or_create(store: &dyn SecretStore) -> StoreResult<Self> {
        if let Some(existing) = Self::load(store)? {
            return Ok(existing);
        }
        let identity = Self::generate()?;
        identity.save(store)?;
        Ok(identity)
    }
    pub fn save(&self, store: &dyn SecretStore) -> StoreResult<()> {
        let bytes = serde_json::to_vec(self).map_err(|_| "Could not encode host identity")?;
        store.put(IDENTITY_NAME, &bytes)
    }
}

pub fn load_enrollment_secret_readonly(store: &dyn SecretStore, origin: &str) -> Option<Secrets> {
    store
        .get(origin)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Secrets>(&bytes).ok())
        .filter(|s| matches!(s.v, 1 | 2) && runner_core::remote::valid_credential(&s.credential.0))
}

pub fn restore(
    store: &dyn SecretStore,
    origin: Option<&str>,
    saved_fingerprint: Option<&str>,
) -> Result<(Option<Identity>, Option<Secrets>), RestoreError> {
    let identity = Identity::load_checked(store)?;
    if identity
        .as_ref()
        .is_some_and(|existing| existing.reset_cleanup_pending)
    {
        return Ok((identity, None));
    }
    let secrets = match origin {
        Some(origin) => match store.get(origin).map_err(RestoreError::Store)? {
            Some(bytes) => {
                let parsed = serde_json::from_slice::<Secrets>(&bytes)
                    .map_err(|_| RestoreError::Recovery("Invalid remote enrollment credential"))?;
                if !matches!(parsed.v, 1 | 2)
                    || !runner_core::remote::valid_credential(&parsed.credential.0)
                {
                    return Err(RestoreError::Recovery(
                        "Invalid remote enrollment credential",
                    ));
                }
                Some(parsed)
            }
            None => None,
        },
        None => {
            if identity.is_none()
                && store
                    .get(runner_core::remote::DEFAULT_ORIGIN)
                    .map_err(RestoreError::Store)?
                    .is_some()
            {
                return Err(RestoreError::Recovery(
                    "Host identity is missing for stored enrollment credential",
                ));
            }
            None
        }
    };
    let expected_fp = saved_fingerprint.filter(|fp| !fp.is_empty());
    match (identity, secrets) {
        (existing_opt, Some(mut secrets)) if secrets.v == 1 => {
            let legacy_secret = secrets
                .key
                .clone()
                .ok_or(RestoreError::Recovery("Missing legacy host key"))?;
            let legacy_key = runner_core::remote::HostKey::from_private(&legacy_secret.0)
                .map_err(RestoreError::Recovery)?;
            let adopted = match existing_opt {
                Some(existing) => {
                    let existing_key = existing.host_key().map_err(RestoreError::Recovery)?;
                    if existing_key.public != legacy_key.public {
                        return Err(RestoreError::Recovery(
                            "Stored host identity conflicts with legacy enrollment key",
                        ));
                    }
                    if let Some(fp) = expected_fp {
                        if runner_core::remote::fingerprint(&existing_key.public) != fp {
                            return Err(RestoreError::Recovery(
                                "Saved host fingerprint does not match stored host identity",
                            ));
                        }
                    }
                    existing
                }
                None => {
                    if let Some(fp) = expected_fp {
                        if runner_core::remote::fingerprint(&legacy_key.public) != fp {
                            return Err(RestoreError::Recovery(
                                "Saved host fingerprint does not match legacy enrollment key",
                            ));
                        }
                    }
                    let adopted = Identity {
                        v: 1,
                        key: legacy_secret,
                        pin: None,
                        reset_cleanup_pending: false,
                    };
                    adopted.save(store).map_err(RestoreError::Store)?;
                    let verified = Identity::load_checked(store)?
                        .ok_or(RestoreError::Store("Could not verify saved host identity"))?;
                    let verified_key = verified.host_key().map_err(RestoreError::Recovery)?;
                    if verified_key.public != legacy_key.public {
                        return Err(RestoreError::Recovery(
                            "Saved host identity verification did not match legacy key",
                        ));
                    }
                    verified
                }
            };
            secrets.v = 2;
            secrets.key = None;
            let bytes = serde_json::to_vec(&secrets)
                .map_err(|_| RestoreError::Store("Could not encode remote secrets"))?;
            let origin = origin.ok_or(RestoreError::Recovery("Missing enrollment origin"))?;
            store.put(origin, &bytes).map_err(RestoreError::Store)?;
            Ok((Some(adopted), Some(secrets)))
        }
        (Some(existing), Some(secrets)) => {
            let existing_key = existing.host_key().map_err(RestoreError::Recovery)?;
            if let Some(extra_key) = &secrets.key {
                let extra = runner_core::remote::HostKey::from_private(&extra_key.0)
                    .map_err(RestoreError::Recovery)?;
                if extra.public != existing_key.public {
                    return Err(RestoreError::Recovery(
                        "Stored host identity conflicts with enrollment key",
                    ));
                }
            }
            if let Some(fp) = expected_fp {
                if runner_core::remote::fingerprint(&existing_key.public) != fp {
                    return Err(RestoreError::Recovery(
                        "Saved host fingerprint does not match stored host identity",
                    ));
                }
            }
            Ok((Some(existing), Some(secrets)))
        }
        (None, Some(_)) => Err(RestoreError::Recovery(
            "Host identity is missing for existing enrollment",
        )),
        (Some(existing), None) => {
            let existing_key = existing.host_key().map_err(RestoreError::Recovery)?;
            if let Some(fp) = expected_fp {
                if runner_core::remote::fingerprint(&existing_key.public) != fp {
                    return Err(RestoreError::Recovery(
                        "Saved host fingerprint does not match stored host identity",
                    ));
                }
            }
            Ok((Some(existing), None))
        }
        (None, None) => Ok((None, None)),
    }
}

pub const CLIENT_KEYS_NAME: &str = "client-keys";
const CLIENT_KEYS_CLEANUP_NAME: &str = "client-keys-cleanup";
const CLIENT_KEYS_ITEM_LIMIT: usize = 2560;
const CLIENT_KEYS_SHARDS_PREFIX: &[u8] = b"RUNNER-CLIENT-KEYS:";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct ClientKeyShards {
    generation: String,
    count: usize,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ClientKeyCleanup {
    previous: Option<ClientKeyShards>,
    pending: Option<ClientKeyShards>,
}
impl ClientKeyCleanup {
    fn save(&self, store: &dyn SecretStore) -> StoreResult<()> {
        let bytes = serde_json::to_vec(self).map_err(|_| "Could not encode client key cleanup")?;
        if bytes.len() > CLIENT_KEYS_ITEM_LIMIT {
            return Err("Client key cleanup record is too large");
        }
        store.put(CLIENT_KEYS_CLEANUP_NAME, &bytes)
    }
    fn recover(
        store: &dyn SecretStore,
        keep: Option<&ClientKeyShards>,
        reset: bool,
    ) -> StoreResult<()> {
        let Some(bytes) = store.get(CLIENT_KEYS_CLEANUP_NAME)? else {
            return Ok(());
        };
        let cleanup: Self = match serde_json::from_slice(&bytes) {
            Ok(cleanup) => cleanup,
            Err(_) if reset => return store.delete(CLIENT_KEYS_CLEANUP_NAME),
            Err(_) => return Err("Invalid client key cleanup"),
        };
        for shards in [cleanup.previous, cleanup.pending].into_iter().flatten() {
            if keep.is_none_or(|keep| keep.generation != shards.generation) {
                shards.delete(store)?;
            }
        }
        store.delete(CLIENT_KEYS_CLEANUP_NAME)
    }
}
impl ClientKeyShards {
    fn decode(bytes: &[u8]) -> StoreResult<Option<Self>> {
        bytes
            .strip_prefix(CLIENT_KEYS_SHARDS_PREFIX)
            .map(|bytes| serde_json::from_slice(bytes).map_err(|_| "Invalid client key shards"))
            .transpose()
    }
    fn name(&self, index: usize) -> String {
        format!("{CLIENT_KEYS_NAME}/{}/{index}", self.generation)
    }
    fn delete(&self, store: &dyn SecretStore) -> StoreResult<()> {
        for index in 0..self.count {
            store.delete(&self.name(index))?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ClientKey {
    pub private: runner_core::remote::Secret,
    pub public: Vec<u8>,
    pub name: String,
    pub paired_at: chrono::DateTime<chrono::Utc>,
}
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ClientKeys(pub std::collections::BTreeMap<String, ClientKey>);
impl ClientKeys {
    pub fn load(store: &dyn SecretStore) -> StoreResult<Self> {
        let Some(bytes) = store.get(CLIENT_KEYS_NAME)? else {
            return Ok(Self::default());
        };
        let bytes = if let Some(shards) = ClientKeyShards::decode(&bytes)? {
            let mut bytes = Vec::new();
            for index in 0..shards.count {
                bytes.extend(
                    store
                        .get(&shards.name(index))?
                        .ok_or("Missing client key shard")?,
                );
            }
            bytes
        } else {
            bytes
        };
        let keys: Self = serde_json::from_slice(&bytes).map_err(|_| "Invalid client keys")?;
        for (fingerprint, key) in &keys.0 {
            runner_core::remote::HostKey::from_private(&key.private.0)?;
            if key.public.len() != 32
                || runner_core::remote::fingerprint(&key.public) != *fingerprint
            {
                return Err("Invalid pinned computer key");
            }
        }
        Ok(keys)
    }
    pub fn save(&self, store: &dyn SecretStore) -> StoreResult<()> {
        self.save_inner(store, false)
    }
    pub fn reset(store: &dyn SecretStore) -> StoreResult<()> {
        Self::default().save_inner(store, true)
    }
    fn save_inner(&self, store: &dyn SecretStore, reset: bool) -> StoreResult<()> {
        let previous = store
            .get(CLIENT_KEYS_NAME)?
            .map(|bytes| ClientKeyShards::decode(&bytes))
            .transpose();
        let previous = match previous {
            Ok(previous) => previous.flatten(),
            Err(_) if reset => None,
            Err(error) => return Err(error),
        };
        if self.0.is_empty() {
            ClientKeyCleanup::recover(store, None, reset)?;
            if let Some(previous) = previous {
                previous.delete(store)?;
            }
            return store.delete(CLIENT_KEYS_NAME);
        }
        ClientKeyCleanup::recover(store, previous.as_ref(), false)?;
        let bytes = serde_json::to_vec(self).map_err(|_| "Could not encode client keys")?;
        let shards = (bytes.len() > CLIENT_KEYS_ITEM_LIMIT).then(|| ClientKeyShards {
            generation: uuid::Uuid::new_v4().to_string(),
            count: bytes.len().div_ceil(CLIENT_KEYS_ITEM_LIMIT),
        });
        if previous.is_some() || shards.is_some() {
            ClientKeyCleanup {
                previous,
                pending: shards.clone(),
            }
            .save(store)?;
        }
        if let Some(shards) = &shards {
            for (index, bytes) in bytes.chunks(CLIENT_KEYS_ITEM_LIMIT).enumerate() {
                store.put(&shards.name(index), bytes)?;
            }
            let mut manifest = CLIENT_KEYS_SHARDS_PREFIX.to_vec();
            manifest.extend(
                serde_json::to_vec(shards).map_err(|_| "Could not encode client key shards")?,
            );
            store.put(CLIENT_KEYS_NAME, &manifest)?;
        } else {
            store.put(CLIENT_KEYS_NAME, &bytes)?;
        }
        // Publication committed the operation; the journal preserves deferred cleanup.
        let _ = ClientKeyCleanup::recover(store, shards.as_ref(), false);
        Ok(())
    }
}

#[cfg(test)]
mod client_key_tests {
    use super::*;
    #[derive(Default)]
    struct LimitedStore {
        memory: MemoryStore,
        fail_manifest: std::sync::atomic::AtomicBool,
    }
    impl SecretStore for LimitedStore {
        fn get(&self, name: &str) -> StoreResult<Option<Vec<u8>>> {
            self.memory.get(name)
        }
        fn put(&self, name: &str, bytes: &[u8]) -> StoreResult<()> {
            assert!(bytes.len() <= 2560);
            if name == CLIENT_KEYS_NAME
                && self
                    .fail_manifest
                    .load(std::sync::atomic::Ordering::Relaxed)
            {
                return Err("test write failure");
            }
            self.memory.put(name, bytes)
        }
        fn delete(&self, name: &str) -> StoreResult<()> {
            self.memory.delete(name)
        }
    }
    #[test]
    fn pairing_growth_shrink_and_delete_fit_windows_credential_items() {
        let store = LimitedStore::default();
        let mut keys = ClientKeys::default();
        for index in 0..100 {
            let key = runner_core::remote::HostKey::generate().unwrap();
            keys.0.insert(
                runner_core::remote::fingerprint(&key.public),
                ClientKey {
                    private: runner_core::remote::Secret(runner_core::remote::encode_key(
                        &key.private,
                    )),
                    public: key.public.to_vec(),
                    name: format!("Host {index} {}", "名".repeat(20)),
                    paired_at: chrono::Utc::now(),
                },
            );
            keys.save(&store).unwrap();
            assert_eq!(ClientKeys::load(&store).unwrap().0.len(), index + 1);
            let count = store.memory.0.lock().unwrap().len();
            assert!(count <= 1 + serde_json::to_vec(&keys).unwrap().len().div_ceil(2560));
        }
        let saved = serde_json::to_vec(&keys).unwrap();
        keys.0.pop_first();
        store
            .fail_manifest
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(keys.save(&store).is_err());
        assert_eq!(
            serde_json::to_vec(&ClientKeys::load(&store).unwrap()).unwrap(),
            saved
        );
        store
            .fail_manifest
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let one = keys.0.pop_first().unwrap();
        keys.0.clear();
        keys.0.insert(one.0, one.1);
        keys.save(&store).unwrap();
        assert_eq!(store.memory.0.lock().unwrap().len(), 1);
        assert_eq!(ClientKeys::load(&store).unwrap().0.len(), 1);
        keys.0.clear();
        keys.save(&store).unwrap();
        assert!(store.memory.0.lock().unwrap().is_empty());
        assert!(ClientKeys::load(&store).unwrap().0.is_empty());
        #[cfg(windows)]
        assert_eq!(
            CLIENT_KEYS_ITEM_LIMIT,
            windows_sys::Win32::Security::Credentials::CRED_MAX_CREDENTIAL_BLOB_SIZE as usize
        );
    }
}

#[cfg(all(test, unix))]
mod file_tests {
    use super::*;
    #[test]
    fn fifo_secret_in_group_writable_root_is_rejected_without_blocking() {
        const CHILD_ROOT: &str = "RUNNER_TEST_FIFO_SECRET_ROOT";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let store = FileStore { root: root.into() };
            assert_eq!(
                store.get(IDENTITY_NAME).unwrap_err(),
                "Secret file must be owned by this user with mode 0600"
            );
            return;
        }
        use std::os::unix::ffi::OsStrExt;
        let root = tempfile::tempdir().unwrap();
        let fifo = std::ffi::CString::new(
            root.path()
                .join("remote-identity.json")
                .as_os_str()
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o775)).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "remote::store::file_tests::fifo_secret_in_group_writable_root_is_rejected_without_blocking", "--nocapture"])
            .env(CHILD_ROOT, root.path())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("FIFO secret blocked startup; child killed and reaped");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::metadata(root.path()).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn group_writable_data_root_can_create_private_secrets() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o775)).unwrap();
        let store = FileStore {
            root: root.path().into(),
        };
        assert!(store.get(IDENTITY_NAME).unwrap().is_none());
        let identity = Identity::generate().unwrap();
        identity.save(&store).unwrap();
        assert_eq!(
            Identity::load(&store).unwrap().unwrap().key.0,
            identity.key.0
        );
        assert_eq!(
            std::fs::metadata(store.path(IDENTITY_NAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn group_writable_data_root_restores_existing_identity_and_enrollment() {
        let root = tempfile::tempdir().unwrap();
        let store = FileStore {
            root: root.path().into(),
        };
        let identity = Identity::generate().unwrap();
        identity.save(&store).unwrap();
        let origin = "https://restore-test.invalid";
        let credential = format!("rhc_{}", "x".repeat(43));
        store
            .put(
                origin,
                &serde_json::to_vec(&Secrets {
                    v: 2,
                    key: None,
                    credential: runner_core::remote::Secret(credential.clone()),
                })
                .unwrap(),
            )
            .unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o775)).unwrap();
        let (restored, enrollment) = restore(&store, Some(origin), None).unwrap();
        assert_eq!(restored.unwrap().key.0, identity.key.0);
        assert_eq!(enrollment.unwrap().credential.0, credential);
        assert_eq!(
            std::fs::metadata(root.path()).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn file_store_rejects_writable_or_symlinked_roots_without_changing_existing_modes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("private");
        let store = FileStore { root: path.clone() };
        assert!(store.get(IDENTITY_NAME).unwrap().is_none());
        store.put(IDENTITY_NAME, b"fixture").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(store.get(IDENTITY_NAME).is_err());
        assert!(store.put(IDENTITY_NAME, b"replacement").is_err());
        assert!(store.delete(IDENTITY_NAME).is_err());
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o777
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let linked = root.path().join("linked");
        std::os::unix::fs::symlink(&path, &linked).unwrap();
        let linked_store = FileStore { root: linked };
        assert!(linked_store.get(IDENTITY_NAME).is_err());
        assert!(linked_store.put(IDENTITY_NAME, b"replacement").is_err());
        assert_eq!(store.get(IDENTITY_NAME).unwrap().unwrap(), b"fixture");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_release_launchers_share_identity_across_restarts_but_not_development() {
        let base = tempfile::tempdir().unwrap();
        let release = base
            .path()
            .join(runner_core::app_paths::app_identifier(false));
        let development = base
            .path()
            .join(runner_core::app_paths::app_identifier(true));
        let app = OsStore::new(&release, false);
        let identity = Identity::generate().unwrap();
        identity.save(&app).unwrap();
        let service = OsStore::new(&release, false);
        let cli = OsStore::new(&release, false);
        assert_eq!(
            Identity::load(&service).unwrap().unwrap().key.0,
            identity.key.0
        );
        assert_eq!(Identity::load(&cli).unwrap().unwrap().key.0, identity.key.0);
        let dev = OsStore::new(&development, true);
        assert!(Identity::load(&dev).unwrap().is_none());
        let dev_identity = Identity::generate().unwrap();
        dev_identity.save(&dev).unwrap();
        assert_ne!(dev_identity.key.0, identity.key.0);
        assert_eq!(Identity::load(&app).unwrap().unwrap().key.0, identity.key.0);
    }

    #[test]
    fn file_items_are_independent_private_and_reject_unsafe_files() {
        let root = tempfile::tempdir().unwrap();
        let store = FileStore {
            root: root.path().into(),
        };
        for (name, value) in [
            (IDENTITY_NAME, b"identity".as_slice()),
            (CLIENT_KEYS_NAME, b"client"),
            ("https://one.invalid", b"one"),
            ("https://two.invalid", b"two"),
        ] {
            store.put(name, value).unwrap();
            assert_eq!(store.get(name).unwrap().unwrap(), value);
            assert_eq!(
                std::fs::metadata(store.path(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        store.delete("https://one.invalid").unwrap();
        assert_eq!(store.get("https://two.invalid").unwrap().unwrap(), b"two");
        assert_eq!(store.get(IDENTITY_NAME).unwrap().unwrap(), b"identity");
        assert_eq!(store.get(CLIENT_KEYS_NAME).unwrap().unwrap(), b"client");
        let path = store.path(CLIENT_KEYS_NAME);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(store.get(CLIENT_KEYS_NAME).is_err());
        store.delete(CLIENT_KEYS_NAME).unwrap();
        std::os::unix::fs::symlink(store.path(IDENTITY_NAME), path).unwrap();
        assert!(store.get(CLIENT_KEYS_NAME).is_err());
    }
    #[test]
    fn mac_development_uses_files_and_production_uses_keychain() {
        let root = tempfile::tempdir().unwrap();
        let debug = OsStore::new(root.path(), true);
        let release = OsStore::new(root.path(), false);
        #[cfg(target_os = "macos")]
        {
            assert!(debug.file.is_some());
            assert!(release.file.is_none());
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(debug.file.is_some());
            assert!(release.file.is_some());
        }
    }
}

#[cfg(all(test, windows))]
mod windows_file_tests {
    use super::*;

    #[test]
    fn windows_debug_uses_per_root_files_and_release_stays_on_credential_manager() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let debug_a = OsStore::new(root_a.path(), true);
        let debug_b = OsStore::new(root_b.path(), true);
        let release = OsStore::new(root_a.path(), false);

        assert!(debug_a.file.is_some());
        assert!(debug_b.file.is_some());
        assert!(release.file.is_none());

        let origin = format!("https://win-debug-iso-{}.invalid", uuid::Uuid::new_v4());
        let id_a = Identity::generate().unwrap();
        let id_b = Identity::generate().unwrap();
        id_a.save(&debug_a).unwrap();
        id_b.save(&debug_b).unwrap();

        let cred_a = format!("rhc_{}", "a".repeat(43));
        let cred_b = format!("rhc_{}", "b".repeat(43));
        debug_a
            .put(
                &origin,
                &serde_json::to_vec(&Secrets {
                    v: 2,
                    key: None,
                    credential: runner_core::remote::Secret(cred_a.clone()),
                })
                .unwrap(),
            )
            .unwrap();
        debug_b
            .put(
                &origin,
                &serde_json::to_vec(&Secrets {
                    v: 2,
                    key: None,
                    credential: runner_core::remote::Secret(cred_b.clone()),
                })
                .unwrap(),
            )
            .unwrap();

        let key_a = runner_core::remote::HostKey::generate().unwrap();
        let mut keys_a = ClientKeys::default();
        keys_a.0.insert(
            runner_core::remote::fingerprint(&key_a.public),
            ClientKey {
                private: runner_core::remote::Secret(runner_core::remote::encode_key(
                    &key_a.private,
                )),
                public: key_a.public.to_vec(),
                name: "Host A".into(),
                paired_at: chrono::Utc::now(),
            },
        );
        keys_a.save(&debug_a).unwrap();

        let key_b = runner_core::remote::HostKey::generate().unwrap();
        let mut keys_b = ClientKeys::default();
        keys_b.0.insert(
            runner_core::remote::fingerprint(&key_b.public),
            ClientKey {
                private: runner_core::remote::Secret(runner_core::remote::encode_key(
                    &key_b.private,
                )),
                public: key_b.public.to_vec(),
                name: "Host B".into(),
                paired_at: chrono::Utc::now(),
            },
        );
        keys_b.save(&debug_b).unwrap();

        assert!(root_a.path().join("remote-identity.json").is_file());
        assert!(root_a.path().join("remote-client-keys.json").is_file());
        assert!(root_b.path().join("remote-identity.json").is_file());
        assert!(root_b.path().join("remote-client-keys.json").is_file());

        let (restored_a, secrets_a) = restore(&debug_a, Some(&origin), None).unwrap();
        let (restored_b, secrets_b) = restore(&debug_b, Some(&origin), None).unwrap();
        assert_eq!(restored_a.unwrap().key.0, id_a.key.0);
        assert_eq!(restored_b.unwrap().key.0, id_b.key.0);
        assert_ne!(id_a.key.0, id_b.key.0);
        assert_eq!(secrets_a.unwrap().credential.0, cred_a);
        assert_eq!(secrets_b.unwrap().credential.0, cred_b);
        assert_eq!(
            ClientKeys::load(&debug_a)
                .unwrap()
                .0
                .values()
                .next()
                .unwrap()
                .name,
            "Host A"
        );
        assert_eq!(
            ClientKeys::load(&debug_b)
                .unwrap()
                .0
                .values()
                .next()
                .unwrap()
                .name,
            "Host B"
        );

        // Overwrite atomically and delete in root A without touching root B.
        debug_a.put(&origin, b"replaced").unwrap();
        assert_eq!(
            debug_a.get(&origin).unwrap().as_deref(),
            Some(b"replaced".as_slice())
        );
        debug_a.delete(&origin).unwrap();
        assert!(debug_a.get(&origin).unwrap().is_none());
        let (_, still_b) = restore(&debug_b, Some(&origin), None).unwrap();
        assert_eq!(still_b.unwrap().credential.0, cred_b);

        // Windows debug FileStore must never touch Windows Credential Manager.
        let cred_manager = OsStore::named(root_a.path(), &debug_a.namespace);
        assert!(cred_manager.file.is_none());
        assert!(cred_manager.get(&origin).unwrap().is_none());
    }

    #[test]
    fn windows_file_store_rejects_reparse_points_on_root_and_secret_files() {
        let base = tempfile::tempdir().unwrap();
        let real_root = base.path().join("real-root");
        let store = FileStore {
            root: real_root.clone(),
        };
        assert!(store.get(IDENTITY_NAME).unwrap().is_none());
        store.put(IDENTITY_NAME, b"fixture").unwrap();
        assert_eq!(
            store.get(IDENTITY_NAME).unwrap().as_deref(),
            Some(b"fixture".as_slice())
        );

        // Directory junction as root (with and without trailing separator).
        let linked_root = base.path().join("linked-root");
        junction::create(&real_root, &linked_root).unwrap();
        for variant in [
            linked_root.clone(),
            PathBuf::from(format!("{}\\", linked_root.display())),
        ] {
            let linked_store = FileStore { root: variant };
            assert_eq!(
                linked_store.get(IDENTITY_NAME).unwrap_err(),
                "Secret directory must not be a symlink or reparse point"
            );
            assert_eq!(
                linked_store.put(IDENTITY_NAME, b"overwrite").unwrap_err(),
                "Secret directory must not be a symlink or reparse point"
            );
            assert_eq!(
                linked_store.delete(IDENTITY_NAME).unwrap_err(),
                "Secret directory must not be a symlink or reparse point"
            );
        }
        assert_eq!(
            store.get(IDENTITY_NAME).unwrap().as_deref(),
            Some(b"fixture".as_slice())
        );

        // Dangling directory junction as root must be rejected before `create_dir_all`.
        let dangling_target = base.path().join("dangling-target");
        let dangling_root = base.path().join("dangling-root");
        std::fs::create_dir(&dangling_target).unwrap();
        junction::create(&dangling_target, &dangling_root).unwrap();
        std::fs::remove_dir(&dangling_target).unwrap();
        let dangling_store = FileStore {
            root: dangling_root.clone(),
        };
        assert_eq!(
            dangling_store.get(IDENTITY_NAME).unwrap_err(),
            "Secret directory must not be a symlink or reparse point"
        );
        assert_eq!(
            dangling_store.put(IDENTITY_NAME, b"escape").unwrap_err(),
            "Secret directory must not be a symlink or reparse point"
        );
        assert_eq!(
            dangling_store.delete(IDENTITY_NAME).unwrap_err(),
            "Secret directory must not be a symlink or reparse point"
        );
        assert!(!dangling_target.exists());

        // Directory junction placed at a secret file path.
        let decoy_dir = base.path().join("decoy");
        std::fs::create_dir(&decoy_dir).unwrap();
        let junction_secret = store.path(CLIENT_KEYS_NAME);
        junction::create(&decoy_dir, &junction_secret).unwrap();
        assert_eq!(
            store.get(CLIENT_KEYS_NAME).unwrap_err(),
            "Secret file must not be a symlink or reparse point"
        );
        assert_eq!(
            store.put(CLIENT_KEYS_NAME, b"overwrite").unwrap_err(),
            "Secret file must not be a symlink or reparse point"
        );
        assert_eq!(
            store.delete(CLIENT_KEYS_NAME).unwrap_err(),
            "Secret file must not be a symlink or reparse point"
        );

        // Plain subdirectory placed at a secret file path.
        let dir_origin = "https://dir-secret.invalid";
        std::fs::create_dir(store.path(dir_origin)).unwrap();
        assert_eq!(
            store.get(dir_origin).unwrap_err(),
            "Secret file must be a regular file"
        );
        assert_eq!(
            store.put(dir_origin, b"data").unwrap_err(),
            "Secret file must be a regular file"
        );
        assert_eq!(
            store.delete(dir_origin).unwrap_err(),
            "Secret file must be a regular file"
        );

        // Also cover NTFS file symlinks whenever the host permits creating them.
        let symlink_origin = "https://file-symlink.invalid";
        let symlink_path = store.path(symlink_origin);
        if std::os::windows::fs::symlink_file(store.path(IDENTITY_NAME), &symlink_path).is_ok() {
            assert_eq!(
                store.get(symlink_origin).unwrap_err(),
                "Secret file must not be a symlink or reparse point"
            );
            assert_eq!(
                store.put(symlink_origin, b"overwrite").unwrap_err(),
                "Secret file must not be a symlink or reparse point"
            );
            assert_eq!(
                store.delete(symlink_origin).unwrap_err(),
                "Secret file must not be a symlink or reparse point"
            );
            assert_eq!(
                store.get(IDENTITY_NAME).unwrap().as_deref(),
                Some(b"fixture".as_slice())
            );
        }

        // Remove junctions before `TempDir` drop so recursive removal never trips on them.
        let _ = junction::delete(&linked_root);
        let _ = std::fs::remove_dir(&linked_root);
        let _ = junction::delete(&dangling_root);
        let _ = std::fs::remove_dir(&dangling_root);
        let _ = junction::delete(&junction_secret);
        let _ = std::fs::remove_dir(&junction_secret);
    }
}
