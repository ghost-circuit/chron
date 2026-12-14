use std::{collections::HashMap, fmt};

use secret_service::{EncryptionType, blocking::SecretService};
use zeroize::Zeroizing;

use super::DbError;

const SERVICE: &str = "org.chron.TimeTracker";
const LABEL: &str = "Chron database encryption key";

pub trait KeyStore {
    fn load(&self, salt: &[u8; 16]) -> Result<DbKey, DbError>;
    fn store(&self, salt: &[u8; 16], key: &DbKey) -> Result<(), DbError>;

    fn store_recovered(&self, salt: &[u8; 16], key: &DbKey) -> Result<(), DbError> {
        self.store(salt, key)
    }
}

#[derive(Clone)]
pub struct DbKey(Zeroizing<[u8; 32]>);

impl fmt::Debug for DbKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DbKey([REDACTED])")
    }
}

impl DbKey {
    pub fn generate() -> Result<Self, DbError> {
        let mut bytes = Zeroizing::new([0; 32]);
        getrandom::fill(&mut *bytes).map_err(|_| {
            DbError::Invalid("the operating system could not generate an encryption key".into())
        })?;
        Ok(Self(bytes))
    }

    pub fn from_recovery_string(value: &str) -> Result<Self, DbError> {
        if value.len() > 128 {
            return Err(DbError::Invalid("the recovery key is too long".into()));
        }
        let compact = Zeroizing::new(
            value
                .chars()
                .filter(|character| *character != '-' && !character.is_ascii_whitespace())
                .collect::<String>(),
        );
        if compact.len() != 64 || !compact.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(DbError::Invalid(
                "the recovery key must contain 64 hexadecimal characters".into(),
            ));
        }

        let mut bytes = Zeroizing::new([0; 32]);
        for (index, byte) in bytes.iter_mut().enumerate() {
            let pair = &compact[index * 2..index * 2 + 2];
            *byte = u8::from_str_radix(pair, 16).map_err(|_| {
                DbError::Invalid("the recovery key contains invalid characters".into())
            })?;
        }
        Ok(Self(bytes))
    }

    pub fn to_recovery_string(&self) -> Zeroizing<String> {
        let mut value = String::with_capacity(71);
        for (index, byte) in self.0.iter().enumerate() {
            if index > 0 && index % 4 == 0 {
                value.push('-');
            }
            use fmt::Write;
            write!(&mut value, "{byte:02x}").expect("writing to a string cannot fail");
        }
        Zeroizing::new(value)
    }

    pub(crate) fn sqlcipher_key(&self, salt: Option<&str>) -> Zeroizing<String> {
        let mut value = String::with_capacity(99);
        value.push_str("x'");
        for byte in self.0.iter() {
            use fmt::Write;
            write!(&mut value, "{byte:02x}").expect("writing to a string cannot fail");
        }
        if let Some(salt) = salt {
            value.push_str(salt);
        }
        value.push('\'');
        Zeroizing::new(value)
    }

    pub(crate) fn raw_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

pub struct DesktopKeyStore;

impl KeyStore for DesktopKeyStore {
    fn load(&self, salt: &[u8; 16]) -> Result<DbKey, DbError> {
        let service = service()?;
        let collection = service
            .get_default_collection()
            .map_err(|_| keyring_unavailable())?;
        if collection.is_locked().map_err(|_| keyring_unavailable())? {
            return Err(keyring_unavailable());
        }
        let encoded_salt = encode_salt(salt);
        let attributes = attributes(&encoded_salt);
        let items = collection
            .search_items(attributes)
            .map_err(|_| keyring_unavailable())?;
        match items.as_slice() {
            [] => Err(DbError::Invalid("Chron's database key is missing from the desktop keyring. Use `chron recover-key` with your recovery key.".into())),
            [item] => {
                if item.is_locked().map_err(|_| keyring_unavailable())? {
                    return Err(keyring_unavailable());
                }
                let secret = Zeroizing::new(item.get_secret().map_err(|_| keyring_unavailable())?);
                if secret.len() != 32 {
                    return Err(DbError::Invalid(
                        "Chron's database key in the desktop keyring is invalid".into(),
                    ));
                }
                let mut bytes = Zeroizing::new([0; 32]);
                bytes.copy_from_slice(secret.as_slice());
                Ok(DbKey(bytes))
            }
            _ => Err(DbError::Invalid("multiple Chron database keys match this database".into())),
        }
    }

    fn store(&self, salt: &[u8; 16], key: &DbKey) -> Result<(), DbError> {
        store_key(salt, key, false)
    }

    fn store_recovered(&self, salt: &[u8; 16], key: &DbKey) -> Result<(), DbError> {
        store_key(salt, key, true)
    }
}

fn store_key(salt: &[u8; 16], key: &DbKey, verified_recovery: bool) -> Result<(), DbError> {
    let service = service()?;
    let collection = service
        .get_default_collection()
        .map_err(|_| keyring_unavailable())?;
    if collection.is_locked().map_err(|_| keyring_unavailable())? {
        return Err(keyring_unavailable());
    }
    let encoded_salt = encode_salt(salt);
    let attributes = attributes(&encoded_salt);
    let items = collection
        .search_items(attributes.clone())
        .map_err(|_| keyring_unavailable())?;
    match items.as_slice() {
        [item] => {
            if item.is_locked().map_err(|_| keyring_unavailable())? {
                return Err(keyring_unavailable());
            }
            if verified_recovery {
                item.set_secret(&key.0[..], "application/octet-stream")
                    .map_err(|_| keyring_unavailable())?;
                return Ok(());
            }
            let existing = Zeroizing::new(item.get_secret().map_err(|_| keyring_unavailable())?);
            if existing.len() != 32 {
                return Err(DbError::Invalid(
                    "Chron's database key in the desktop keyring is invalid".into(),
                ));
            }
            if existing.as_slice() == key.0.as_slice() {
                return Ok(());
            }
            Err(DbError::Invalid(
                "a different key is already saved for this database".into(),
            ))
        }
        [] => {
            // Another process may recover a copy with this salt after our lookup.
            collection
                .create_item(
                    LABEL,
                    attributes,
                    &key.0[..],
                    verified_recovery,
                    "application/octet-stream",
                )
                .map_err(|_| keyring_unavailable())?;
            Ok(())
        }
        _ => Err(DbError::Invalid(
            "multiple Chron database keys match this database".into(),
        )),
    }
}

fn service() -> Result<SecretService<'static>, DbError> {
    SecretService::connect(EncryptionType::Dh).map_err(|_| keyring_unavailable())
}

fn attributes(encoded_salt: &str) -> HashMap<&'static str, &str> {
    HashMap::from([("application", SERVICE), ("database-salt", encoded_salt)])
}

fn encode_salt(salt: &[u8; 16]) -> String {
    let mut encoded_salt = String::with_capacity(32);
    for byte in salt {
        use fmt::Write;
        write!(&mut encoded_salt, "{byte:02x}").expect("writing to a string cannot fail");
    }
    encoded_salt
}

fn keyring_unavailable() -> DbError {
    DbError::Invalid(
        "the desktop keyring is locked or unavailable. Unlock your GNOME Keyring and try again"
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::{DbKey, DesktopKeyStore, KeyStore};

    #[test]
    #[ignore = "requires a disposable unlocked Secret Service session"]
    fn concurrent_recovery_creates_one_keyring_item() {
        let mut salt = [0; 16];
        getrandom::fill(&mut salt).unwrap();
        let key = DbKey::generate().unwrap();
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    DesktopKeyStore.store_recovered(&salt, &key).unwrap();
                });
            }
        });
        // A second matching item would cause the normal open path to reject the keyring.
        assert!(DesktopKeyStore.load(&salt).unwrap().raw_bytes() == key.raw_bytes());
    }

    #[test]
    fn recovery_key_round_trips_with_grouping_and_case_changes() {
        let key = DbKey::from_recovery_string(
            "0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789abcdef",
        )
        .unwrap();
        let encoded = key.to_recovery_string();
        let decoded = DbKey::from_recovery_string(&encoded).unwrap();

        assert_eq!(key.to_recovery_string(), decoded.to_recovery_string());
        assert_eq!(key.raw_bytes(), decoded.raw_bytes());
        assert_eq!(format!("{key:?}"), "DbKey([REDACTED])");
        assert_eq!(
            key.sqlcipher_key(None).as_str(),
            "x'0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'"
        );
    }

    #[test]
    fn recovery_key_rejects_wrong_length_and_non_hex_input() {
        assert!(DbKey::from_recovery_string("short").is_err());
        assert!(
            DbKey::from_recovery_string(
                "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
            )
            .is_err()
        );
    }
}
