//! Encrypted account store, file-compatible with the C# version. Every secret is encrypted on its
//! own with the account's GUID bound in, so a blob copied onto another account fails to decrypt.
use crate::model::{Account, Status, write_atomic};
use aes_gcm::{Aes256Gcm, KeyInit, aead::{Aead, Payload}};
use base64::{Engine, prelude::BASE64_STANDARD as B64};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::*;

const CHECK: &[u8] = b"altmanager-vault-check";
/// DPAPI entropy is part of the key. Builds before and after the rename used different values, so
/// opening tries both and keeps using whichever one the vault was made with.
const ENTROPIES: [&str; 2] = ["AltManager.Vault.v1", "Method.Vault.v1"];

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct VaultFile {
    version: u32,
    cipher: String,
    salt: Option<String>,
    check: String,
    accounts: Vec<Account>,
}

enum Cipher {
    Dpapi(&'static str),
    Aes(Box<Aes256Gcm>),
}

pub enum OpenError {
    /// The vault needs a master password, or the one given was wrong.
    Password { wrong: bool },
    Other(String),
}

#[derive(Clone, Copy)]
pub enum Secret {
    Cookie,
    Password,
    Totp,
}

pub struct Vault {
    path: PathBuf,
    cipher: Cipher,
    file: VaultFile,
    /// How many accounts the file on disk has.
    on_disk: usize,
}

impl Vault {
    /// Opens the vault, or creates one: with a password if given, otherwise DPAPI.
    pub fn open(path: &Path, password: Option<&str>) -> Result<Vault, OpenError> {
        let other = |e: String| OpenError::Other(e);
        if !path.exists() {
            let (cipher, salt) = match password {
                Some(p) => {
                    let mut salt = [0u8; 16];
                    getrandom::fill(&mut salt).map_err(|e| other(e.to_string()))?;
                    (aes(p, &salt), Some(B64.encode(salt)))
                }
                None => (Cipher::Dpapi(ENTROPIES[0]), None),
            };
            let check = B64.encode(cipher.encrypt(CHECK, b"check").map_err(other)?);
            let id = if salt.is_some() { "aesgcm" } else { "dpapi" };
            let file = VaultFile { version: 1, cipher: id.into(), salt, check, accounts: vec![] };
            let mut vault = Vault { path: path.into(), cipher, file, on_disk: 0 };
            vault.save().map_err(other)?;
            return Ok(vault);
        }

        let bytes = std::fs::read(path).map_err(|e| other(format!("Can't read the vault: {e}")))?;
        let file: VaultFile = serde_json::from_slice(&bytes).map_err(|e| {
            other(format!("The vault file is damaged ({e}). Close Method, then replace it with vault.json.bak next to it, or the newest file in the backups folder."))
        })?;
        let check = B64.decode(&file.check).map_err(|e| other(e.to_string()))?;
        let opens = |c: &Cipher| c.decrypt(&check, b"check").is_ok_and(|p| p == CHECK);

        let cipher = match file.cipher.as_str() {
            "dpapi" => ENTROPIES.into_iter().map(Cipher::Dpapi).find(opens).ok_or_else(|| {
                other("This vault belongs to a different Windows user or PC, so it can't be opened here.".into())
            })?,
            "aesgcm" => {
                let salt = B64.decode(file.salt.as_deref().unwrap_or_default()).map_err(|e| other(e.to_string()))?;
                let Some(p) = password else { return Err(OpenError::Password { wrong: false }) };
                Some(aes(p, &salt)).filter(opens).ok_or(OpenError::Password { wrong: true })?
            }
            c => return Err(other(format!("Unknown vault type '{c}'."))),
        };
        let on_disk = file.accounts.len();
        Ok(Vault { path: path.into(), cipher, file, on_disk })
    }

    pub fn has_password(&self) -> bool {
        matches!(self.cipher, Cipher::Aes(_))
    }

    /// Checks a retyped master password. Vaults without one accept anything.
    pub fn verify(&self, password: &str) -> bool {
        let decode = |s: &str| B64.decode(s).unwrap_or_default();
        !self.has_password()
            || aes(password, &decode(self.file.salt.as_deref().unwrap_or_default()))
                .decrypt(&decode(&self.file.check), b"check")
                .is_ok_and(|p| p == CHECK)
    }

    /// Keeps a dated copy every 3 hours, and before a save that removes accounts. Best effort.
    fn back_up(&self) {
        let dir = self.path.with_file_name("backups");
        let name = |t: chrono::DateTime<chrono::Local>| t.format("vault-%Y%m%d-%H%M%S.json").to_string();
        let ours = |n: &String| n.starts_with("vault-") && n.ends_with(".json");
        let mut kept: Vec<String> =
            std::fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|f| f.file_name().into_string().ok()).filter(ours).collect();
        kept.sort();
        // Removing accounts one by one shouldn't push the older copies out, so those are a minute apart.
        let gap = if self.file.accounts.len() < self.on_disk { chrono::Duration::minutes(1) } else { chrono::Duration::hours(3) };
        let now = chrono::Local::now();
        if self.on_disk == 0 || kept.last().is_some_and(|last| *last > name(now - gap)) {
            return;
        }
        let _ = std::fs::create_dir_all(&dir);
        if std::fs::copy(&self.path, dir.join(name(now))).is_ok() {
            for old in kept.iter().rev().skip(29) {
                let _ = std::fs::remove_file(dir.join(old));
            }
        }
    }

    pub fn save(&mut self) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(&self.file).map_err(|e| e.to_string())?;
        if self.path.exists() {
            self.back_up();
            let _ = std::fs::copy(&self.path, self.path.with_extension("json.bak"));
        }
        write_atomic(&self.path, &json).map_err(|e| format!("Couldn't save the vault: {e}"))?;
        self.on_disk = self.file.accounts.len();
        Ok(())
    }

    pub fn accounts(&self) -> &[Account] {
        &self.file.accounts
    }

    pub fn get(&self, id: uuid::Uuid) -> Option<&Account> {
        self.file.accounts.iter().find(|a| a.id == id)
    }

    pub fn get_mut(&mut self, id: uuid::Uuid) -> Option<&mut Account> {
        self.file.accounts.iter_mut().find(|a| a.id == id)
    }

    pub fn accounts_mut(&mut self) -> &mut Vec<Account> {
        &mut self.file.accounts
    }

    /// Adds the account, or refreshes it if that Roblox user is already stored.
    pub fn upsert(&mut self, user_id: i64, name: &str, display: &str, group: &str) -> uuid::Uuid {
        let accounts = &mut self.file.accounts;
        let i = accounts.iter().position(|a| a.user_id == user_id).unwrap_or_else(|| {
            accounts.push(Account { user_id, group: group.into(), ..Default::default() });
            accounts.len() - 1
        });
        let a = &mut accounts[i];
        a.username = name.into();
        a.display_name = display.into();
        a.status = Status::Valid;
        a.last_validated = Some(chrono::Utc::now());
        a.id
    }

    pub fn secret(&self, a: &Account, kind: Secret) -> Option<String> {
        let blob = match kind {
            Secret::Cookie => &a.encrypted_cookie,
            Secret::Password => &a.encrypted_password,
            Secret::Totp => &a.encrypted_totp_secret,
        };
        let plain = self.cipher.decrypt(&B64.decode(blob).ok().filter(|b| !b.is_empty())?, &context(a, kind)).ok()?;
        String::from_utf8(plain).ok()
    }

    /// Stores a secret; an empty value clears it.
    pub fn set_secret(&mut self, id: uuid::Uuid, kind: Secret, value: &str) -> Result<(), String> {
        let a = self.file.accounts.iter_mut().find(|a| a.id == id).ok_or("That account no longer exists.")?;
        let blob = match value {
            "" => String::new(),
            v => B64.encode(self.cipher.encrypt(v.as_bytes(), &context(a, kind))?),
        };
        match kind {
            Secret::Cookie => a.encrypted_cookie = blob,
            Secret::Password => a.encrypted_password = blob,
            Secret::Totp => a.encrypted_totp_secret = blob,
        }
        Ok(())
    }
}

/// The GUID in .NET's byte order, plus a suffix so one kind of secret can't stand in for another.
fn context(a: &Account, kind: Secret) -> Vec<u8> {
    let suffix: &[u8] = match kind {
        Secret::Cookie => b"",
        Secret::Password => b"pw",
        Secret::Totp => b"totp",
    };
    [&a.id.to_bytes_le()[..], suffix].concat()
}

fn aes(password: &str, salt: &[u8]) -> Cipher {
    let key = pbkdf2::pbkdf2_hmac_array::<sha2::Sha256, 32>(password.as_bytes(), salt, 600_000);
    Cipher::Aes(Box::new(Aes256Gcm::new(&key.into())))
}

impl Cipher {
    fn encrypt(&self, plain: &[u8], context: &[u8]) -> Result<Vec<u8>, String> {
        match self {
            Cipher::Dpapi(e) => dpapi(true, plain, &[e.as_bytes(), context].concat()),
            Cipher::Aes(c) => {
                let mut nonce = [0u8; 12];
                getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
                let ct = c
                    .encrypt(&nonce.into(), Payload { msg: plain, aad: context })
                    .map_err(|_| "Encryption failed.")?;
                // File layout is nonce | tag | ciphertext; the crate returns ciphertext | tag.
                let (body, tag) = ct.split_at(ct.len() - 16);
                Ok([&nonce[..], tag, body].concat())
            }
        }
    }

    fn decrypt(&self, blob: &[u8], context: &[u8]) -> Result<Vec<u8>, String> {
        match self {
            Cipher::Dpapi(e) => dpapi(false, blob, &[e.as_bytes(), context].concat()),
            Cipher::Aes(c) => {
                let (nonce, rest) = blob.split_first_chunk::<12>().ok_or("Ciphertext too short.")?;
                let (tag, body) = rest.split_first_chunk::<16>().ok_or("Ciphertext too short.")?;
                c.decrypt(nonce.into(), Payload { msg: &[body, tag].concat(), aad: context })
                    .map_err(|_| "Wrong key or damaged data.".into())
            }
        }
    }
}

fn dpapi(protect: bool, data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let blob = |b: &[u8]| CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 };
    let (input, entropy) = (blob(data), blob(entropy));
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: both blobs outlive the call; on success Windows owns `out` until LocalFree.
    unsafe {
        let ui = CRYPTPROTECT_UI_FORBIDDEN;
        if protect {
            CryptProtectData(&input, None, Some(&entropy), None, None, ui, &mut out)
        } else {
            CryptUnprotectData(&input, None, Some(&entropy), None, None, ui, &mut out)
        }
        .map_err(|e| e.message())?;
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(password: Option<&str>) {
        let dir = std::env::temp_dir().join(format!("method-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("vault.json");
        let mut v = Vault::open(&path, password).ok().unwrap();
        let (a, b) = (v.upsert(1, "one", "One", "G"), v.upsert(2, "two", "Two", "G"));
        v.set_secret(a, Secret::Cookie, "cookie-a").unwrap();
        v.set_secret(a, Secret::Password, "pass-a").unwrap();
        v.save().unwrap();

        let mut v = Vault::open(&path, password).ok().unwrap();
        assert_eq!(v.secret(v.get(a).unwrap(), Secret::Cookie).unwrap(), "cookie-a");
        assert_eq!(v.secret(v.get(a).unwrap(), Secret::Password).unwrap(), "pass-a");
        // A blob moved to another account, or another kind of secret, must not decrypt.
        let stolen = v.get(a).unwrap().encrypted_cookie.clone();
        v.get_mut(b).unwrap().encrypted_cookie = stolen.clone();
        v.get_mut(a).unwrap().encrypted_password = stolen;
        assert!(v.secret(v.get(b).unwrap(), Secret::Cookie).is_none());
        assert!(v.secret(v.get(a).unwrap(), Secret::Password).is_none());
        if password.is_some() {
            assert!(matches!(Vault::open(&path, Some("nope")), Err(OpenError::Password { wrong: true })));
            assert!(matches!(Vault::open(&path, None), Err(OpenError::Password { wrong: false })));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn backs_up_before_accounts_go() {
        let dir = std::env::temp_dir().join(format!("method-test-{}", uuid::Uuid::new_v4()));
        let mut v = Vault::open(&dir.join("vault.json"), None).ok().unwrap();
        let backups = || std::fs::read_dir(dir.join("backups")).map(|d| d.flatten().map(|f| f.path()).collect::<Vec<_>>()).unwrap_or_default();
        for i in 0..3 {
            v.upsert(i, "a", "A", "G");
        }
        v.save().unwrap();
        assert_eq!(backups().len(), 0); // the file had no accounts yet
        v.accounts_mut().clear();
        v.save().unwrap();
        assert_eq!(Vault::open(&backups()[0], None).ok().unwrap().accounts().len(), 3);

        // Old copies go once there are 30.
        std::fs::remove_file(&backups()[0]).unwrap();
        for i in 10..50 {
            std::fs::write(dir.join(format!("backups/vault-20200101-0000{i}.json")), "old").unwrap();
        }
        v.upsert(1, "a", "A", "G");
        v.save().unwrap();
        v.save().unwrap();
        let left = backups();
        assert_eq!(left.len(), 30);
        assert!(!left.iter().any(|p| p.ends_with("vault-20200101-000010.json")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dpapi_round_trip() {
        round_trip(None);
    }

    #[test]
    fn password_round_trip() {
        round_trip(Some("correct horse"));
    }

    /// Set METHOD_INTEROP to a folder of vaults written by the C# build.
    #[test]
    fn opens_csharp_vaults() {
        let Some(dir) = std::env::var_os("METHOD_INTEROP").map(PathBuf::from) else { return };
        for (file, password) in [("dpapi.json", None), ("aes.json", Some("pä55 word"))] {
            let mut v = Vault::open(&dir.join(file), password).ok().unwrap();
            let a = v.accounts()[0].clone();
            assert_eq!((a.username.as_str(), a.robux, a.status), ("CSharpUser", Some(1234), Status::Banned));
            assert_eq!(a.window_bounds.unwrap().width, 800);
            assert_eq!(v.secret(&a, Secret::Cookie).unwrap(), "_|WARNING:-cs");
            assert_eq!(v.secret(&a, Secret::Password).unwrap(), "cs-pass");
            assert_eq!(v.secret(&a, Secret::Totp).unwrap(), "JBSWY3DPEHPK3PXP");
            v.set_secret(a.id, Secret::Cookie, "from-rust").unwrap();
            v.save().unwrap();
        }
    }
}
