//! Saved sign-ins. The password is encrypted by Windows for the current user before it reaches the database.

use rusqlite::{Connection, OptionalExtension, params};

/// What identifies a saved password: `https://example.com` and the user name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Login {
    pub origin: String,
    pub username: String,
}

impl Login {
    /// Mixed into the encryption, so an entry copied to another site or user in the file does not open.
    fn entropy(&self) -> Vec<u8> {
        format!("wooble\0{}\0{}", self.origin, self.username).into_bytes()
    }

    fn has_nul(&self) -> bool {
        self.origin.contains('\0') || self.username.contains('\0')
    }
}

pub(crate) fn wipe_bytes(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, writable reference to a `u8`.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

pub(crate) fn wipe_string(text: String) {
    let mut bytes = text.into_bytes();
    wipe_bytes(&mut bytes);
}

pub(crate) const TABLES: &str = "
    CREATE TABLE logins (
        origin TEXT NOT NULL, username TEXT NOT NULL, secret BLOB NOT NULL, PRIMARY KEY (origin, username)
    );
    CREATE TABLE logins_never (origin TEXT PRIMARY KEY);
    PRAGMA user_version = 7;";

type Logins = (Vec<Login>, Vec<String>);

/// The saved sign-ins without their passwords, and the sites never to ask about.
pub(crate) fn list(db: &Connection) -> rusqlite::Result<Logins> {
    let mut logins = db.prepare("SELECT origin, username FROM logins ORDER BY origin, username")?;
    let logins = logins.query_map([], |row| Ok(Login { origin: row.get(0)?, username: row.get(1)? }))?;
    let mut never = db.prepare("SELECT origin FROM logins_never ORDER BY origin")?;
    let never = never.query_map([], |row| row.get(0))?;
    Ok((logins.collect::<rusqlite::Result<_>>()?, never.collect::<rusqlite::Result<_>>()?))
}

pub(crate) fn save(db: &Connection, login: &Login, password: &str) -> Result<(), String> {
    if login.has_nul() {
        return Err("Login origin and username cannot contain NUL bytes".into());
    }
    let secret = protection::protect(password.as_bytes(), &login.entropy()).ok_or("Windows did not encrypt the password")?;
    let sql = "INSERT INTO logins (origin, username, secret) VALUES (?1, ?2, ?3)
               ON CONFLICT(origin, username) DO UPDATE SET secret = excluded.secret";
    db.execute(sql, params![login.origin, login.username, secret]).map(|_| ()).map_err(|error| error.to_string())
}

pub(crate) fn password(db: &Connection, login: &Login) -> Option<String> {
    if login.has_nul() {
        return None;
    }
    let sql = "SELECT secret FROM logins WHERE origin = ?1 AND username = ?2";
    let secret: Vec<u8> = match db
        .query_row(sql, params![login.origin, login.username], |row| row.get(0))
        .optional()
    {
        Ok(Some(secret)) => secret,
        Ok(None) => return None,
        Err(error) => {
            eprintln!("Wooble could not read a saved password: {error}");
            return None;
        }
    };
    let plain = protection::unprotect(&secret, &login.entropy())?;
    match String::from_utf8(plain) {
        Ok(password) => Some(password),
        Err(error) => {
            let mut bytes = error.into_bytes();
            wipe_bytes(&mut bytes);
            None
        }
    }
}

pub(crate) fn delete(db: &Connection, login: &Login) -> rusqlite::Result<usize> {
    db.execute("DELETE FROM logins WHERE origin = ?1 AND username = ?2", params![login.origin, login.username])
}

pub(crate) fn set_never(db: &Connection, origin: &str, never: bool) -> rusqlite::Result<usize> {
    let sql = if never { "INSERT OR IGNORE INTO logins_never (origin) VALUES (?1)" } else { "DELETE FROM logins_never WHERE origin = ?1" };
    db.execute(sql, [origin])
}

/// The Data Protection API: only programs of the same Windows user can decrypt.
#[cfg(windows)]
mod protection {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{Ordering, compiler_fence};

    #[repr(C)]
    pub(super) struct Blob {
        pub(super) len: u32,
        pub(super) data: *mut u8,
    }

    struct OutputGuard(Blob);

    impl Drop for OutputGuard {
        fn drop(&mut self) {
            if !self.0.data.is_null() {
                // SAFETY: `self.0` owns `self.0.len` bytes allocated by Windows DPAPI (`LocalAlloc`).
                unsafe {
                    for at in 0..self.0.len as usize {
                        self.0.data.add(at).write_volatile(0);
                    }
                    compiler_fence(Ordering::SeqCst);
                    LocalFree(self.0.data.cast());
                }
            }
        }
    }

    /// Fail instead of showing a window.
    const UI_FORBIDDEN: u32 = 1;

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const Blob, description: *const u16, entropy: *const Blob, reserved: *mut c_void,
            prompt: *mut c_void, flags: u32, output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const Blob, description: *mut *mut u16, entropy: *const Blob, reserved: *mut c_void,
            prompt: *mut c_void, flags: u32, output: *mut Blob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    pub(super) fn blob(bytes: &[u8]) -> Option<Blob> {
        let len = bytes.len().try_into().ok()?;
        let data = if bytes.is_empty() {
            null_mut()
        } else {
            bytes.as_ptr().cast_mut()
        };
        Some(Blob { len, data })
    }

    /// Copy the answer of Windows, wipe the original and free it.
    ///
    /// # Safety
    /// `output` must come from a successful call of one of the functions above,
    /// or have `data.is_null()`.
    pub(super) unsafe fn take(output: Blob) -> Vec<u8> {
        let guard = OutputGuard(output);
        if guard.0.data.is_null() || guard.0.len == 0 {
            return Vec::new();
        }
        // SAFETY: `guard.0.data` is non-null and valid for `guard.0.len` bytes until `guard` drops.
        unsafe { std::slice::from_raw_parts(guard.0.data, guard.0.len as usize).to_vec() }
    }

    pub fn protect(data: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
        let (input, entropy) = (blob(data)?, blob(entropy)?);
        let mut output = Blob { len: 0, data: null_mut() };
        // SAFETY: the inputs are only read and outlive the call; Windows allocates the output.
        unsafe {
            let done = CryptProtectData(&input, null(), &entropy, null_mut(), null_mut(), UI_FORBIDDEN, &mut output);
            (done != 0).then(|| take(output))
        }
    }

    pub fn unprotect(data: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
        let (input, entropy) = (blob(data)?, blob(entropy)?);
        let mut output = Blob { len: 0, data: null_mut() };
        // SAFETY: as above.
        unsafe {
            let done = CryptUnprotectData(&input, null_mut(), &entropy, null_mut(), null_mut(), UI_FORBIDDEN, &mut output);
            (done != 0).then(|| take(output))
        }
    }
}

/// Without a protected store nothing is saved.
#[cfg(not(windows))]
mod protection {
    pub fn protect(_data: &[u8], _entropy: &[u8]) -> Option<Vec<u8>> {
        None
    }

    pub fn unprotect(_data: &[u8], _entropy: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_encrypted_and_belongs_to_its_site_and_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile.sqlite3");
        let login = |origin: &str, username: &str| Login { origin: origin.into(), username: username.into() };
        let (ours, other) = (login("https://a.test", "me"), login("https://b.test", "me"));
        let secret = "test-пароль \" \\ 1";
        {
            let (storage, profile) = crate::Storage::open(&path).unwrap();
            assert!(profile.logins.is_empty());
            storage.save_login(ours.clone(), "old".into()).recv().unwrap().unwrap();
            storage.save_login(ours.clone(), secret.into()).recv().unwrap().unwrap();
            assert_eq!(storage.login_password(ours.clone()).recv().unwrap().as_deref(), Some(secret));
            assert_eq!(storage.login_password(other.clone()).recv().unwrap(), None);
            storage.never_save_logins("https://c.test".into(), true);
        }
        for file in std::fs::read_dir(dir.path()).unwrap().flatten() {
            let bytes = std::fs::read(file.path()).unwrap();
            assert!(!bytes.windows(secret.len()).any(|part| part == secret.as_bytes()));
        }
        // Moved to another site by editing the file.
        Connection::open(&path).unwrap().execute("INSERT INTO logins SELECT 'https://b.test', username, secret FROM logins", []).unwrap();
        let (storage, profile) = crate::Storage::open(&path).unwrap();
        assert_eq!((profile.logins, profile.never_logins), (vec![ours.clone(), other.clone()], vec!["https://c.test".to_owned()]));
        assert_eq!(storage.login_password(other).recv().unwrap(), None);
        storage.delete_login(ours.clone());
        assert_eq!(storage.login_password(ours).recv().unwrap(), None);
    }

    #[test]
    fn dpapi_handles_null_and_empty_blobs_and_rejects_nul_in_login() {
        // SAFETY: null data pointer is explicitly handled by `take`.
        let empty_null = unsafe {
            protection::take(protection::Blob {
                len: 0,
                data: std::ptr::null_mut(),
            })
        };
        assert!(empty_null.is_empty());

        // SAFETY: null data pointer with non-zero len must still not dereference.
        let nonzero_null = unsafe {
            protection::take(protection::Blob {
                len: 16,
                data: std::ptr::null_mut(),
            })
        };
        assert!(nonzero_null.is_empty());

        let empty_blob = protection::blob(b"").unwrap();
        assert_eq!(empty_blob.len, 0);
        assert!(empty_blob.data.is_null());

        // Passing empty input uses a null pointer (never a dangling pointer); DPAPI rejects it cleanly.
        assert!(protection::protect(b"", b"entropy").is_none());
        let protected = protection::protect(b"ok", b"entropy").unwrap();
        assert_eq!(protection::unprotect(&protected, b"entropy").as_deref(), Some(b"ok".as_slice()));

        let mut buf = b"secret-password".to_vec();
        wipe_bytes(&mut buf);
        assert!(buf.iter().all(|&b| b == 0));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile.sqlite3");
        let (storage, _) = crate::Storage::open(&path).unwrap();

        let bad_origin = Login {
            origin: "https://a.test\0user".into(),
            username: String::new(),
        };
        let bad_user = Login {
            origin: "https://a.test".into(),
            username: "me\0bad".into(),
        };
        assert!(storage.save_login(bad_origin.clone(), "pw".into()).recv().unwrap().is_err());
        assert!(storage.save_login(bad_user.clone(), "pw".into()).recv().unwrap().is_err());
        assert_eq!(storage.login_password(bad_origin).recv().unwrap(), None);
        assert_eq!(storage.login_password(bad_user).recv().unwrap(), None);

        // Deleting a saved login checkpoints and truncates the WAL immediately.
        let valid = Login {
            origin: "https://wal-erase.test".into(),
            username: "alice".into(),
        };
        storage.save_login(valid.clone(), "top-secret".into()).recv().unwrap().unwrap();
        storage.delete_login(valid.clone());
        assert_eq!(storage.login_password(valid).recv().unwrap(), None);
        let wal = std::fs::read(format!("{}-wal", path.display())).unwrap_or_default();
        assert!(
            !wal.windows(b"wal-erase.test".len()).any(|w| w == b"wal-erase.test"),
            "deleted login origin lingered in WAL"
        );
    }
}
