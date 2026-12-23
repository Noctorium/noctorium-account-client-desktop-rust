//! What is kept between runs: the sign-in, and a few settings.
//!
//! The sign-in is a token that opens the account for ninety days, so it goes into the system's own store
//! for secrets -- Credential Manager, the Keychain, or, on Linux, a file only this
//! user can read. Where the system's store cannot be reached it goes into that file too, and the window says so.

use crate::api::{Session, User};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The keyring's name for this program's entries. Each entry is named for the service it signs in to, so a
/// sign-in to a copy of the service on this machine never replaces the real one.
const KEYRING_SERVICE: &str = "Noctorium Account";

/// Where things are kept.
#[derive(Debug, Clone)]
pub struct Places {
    pub config: PathBuf,
    pub cache: PathBuf,
    /// Whether the system's store for secrets is used at all. Not for the tests, which must never write
    /// into somebody's real Credential Manager, nor under NOCTORIUM_ACCOUNT_HOME.
    pub keyring: bool,
}

impl Places {
    /// Each system's own places: `%APPDATA%` and `%LOCALAPPDATA%` on Windows, Application Support and
    /// Caches on a Mac, `~/.config` and `~/.cache` on Linux. `NOCTORIUM_ACCOUNT_HOME` puts everything in one
    /// folder instead, the sign-in included, to try the program without touching any of them.
    pub fn system() -> Places {
        if let Some(home) = std::env::var_os("NOCTORIUM_ACCOUNT_HOME").filter(|h| !h.is_empty()) {
            return Places::at(PathBuf::from(home));
        }
        let name = if cfg!(target_os = "linux") {
            "noctorium-account"
        } else {
            "Noctorium Account"
        };
        let fallback = std::env::temp_dir();
        let config = dirs::config_dir()
            .unwrap_or_else(|| fallback.clone())
            .join(name);
        let cache = dirs::cache_dir().unwrap_or(fallback).join(name);
        Places {
            config,
            cache,
            // Not on Linux, where the desktop asks for a password to be made up before a keyring takes anything.
            keyring: !cfg!(target_os = "linux"),
        }
    }

    /// Everything in one folder, with no keyring.
    pub fn at(folder: PathBuf) -> Places {
        Places {
            config: folder.clone(),
            cache: folder.join("cache"),
            keyring: false,
        }
    }

    fn token_file(&self) -> PathBuf {
        self.config.join("sign-in.json")
    }

    fn settings_file(&self) -> PathBuf {
        self.config.join("settings.json")
    }
}

/// Where the token ended up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    Keyring,
    /// In this file; why the keyring could not be used, in words, or nothing where it is not meant to be.
    File(PathBuf, String),
}

impl Kept {
    /// A line for the window, when the token is not where it would be expected.
    pub fn note(&self) -> Option<String> {
        match self {
            Kept::Keyring => None,
            Kept::File(_, why) if why.is_empty() => None,
            Kept::File(path, why) => Some(format!(
                "Your sign-in is kept in {}, readable only by you, because the system's keyring could not be used ({why}).",
                path.display()
            )),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct TokenFile {
    service: String,
    token: String,
}

fn keyring_entry(service: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, service).map_err(|e| e.to_string())
}

/// The token saved for [service], from the keyring or the file.
pub fn load_token(places: &Places, service: &str) -> Option<(String, Kept)> {
    if places.keyring {
        if let Ok(entry) = keyring_entry(service) {
            if let Ok(token) = entry.get_password() {
                if !token.is_empty() {
                    return Some((token, Kept::Keyring));
                }
            }
        }
    }
    let path = places.token_file();
    let file: TokenFile = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
    (file.service == service && !file.token.is_empty()).then(|| {
        let why = if places.keyring {
            "it could not be reached when you signed in".to_string()
        } else {
            String::new()
        };
        (file.token, Kept::File(path, why))
    })
}

/// Saves the token for [service], in the keyring if it can be, in a file otherwise.
pub fn save_token(places: &Places, service: &str, token: &str) -> Result<Kept, String> {
    let why = if places.keyring {
        match keyring_entry(service).and_then(|e| e.set_password(token).map_err(|e| e.to_string()))
        {
            Ok(()) => {
                // A file left from a time the keyring was not working would otherwise outlive this sign-in.
                let _ = std::fs::remove_file(places.token_file());
                return Ok(Kept::Keyring);
            }
            Err(why) => why,
        }
    } else {
        String::new()
    };
    let path = places.token_file();
    let body = serde_json::to_string(&TokenFile {
        service: service.into(),
        token: token.into(),
    })
    .map_err(|e| e.to_string())?;
    write_private(&path, body.as_bytes())
        .map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(Kept::File(path, why))
}

/// Forgets the token for [service] wherever it was kept. Who was signed in
/// is the window's to forget, in its settings, which only it writes.
pub fn sign_out(places: &Places, service: &str) {
    if places.keyring {
        if let Ok(entry) = keyring_entry(service) {
            let _ = entry.delete_credential();
        }
    }
    let _ = std::fs::remove_file(places.token_file());
}

/// What the window remembers that is not a secret.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The address last signed in with, so the form has it ready.
    pub email: String,
    /// Who is signed in, and to which service, so the window can name them before the service answers.
    pub user: Option<User>,
    pub service: String,
    /// The classic winged picture as the window's icon and mark, instead of the new drawing.
    pub classic_icon: bool,
}

impl Settings {
    pub fn load(places: &Places) -> Settings {
        std::fs::read_to_string(places.settings_file())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, places: &Places) -> std::io::Result<()> {
        let body = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        write_replacing(&places.settings_file(), body.as_bytes())
    }

    /// Remembers who signed in.
    pub fn signed_in(&mut self, session: &Session, service: &str) {
        self.email = session.user.email.clone();
        self.user = Some(session.user.clone());
        self.service = service.to_string();
    }

    /// The user, if they were signed in to this same service.
    pub fn user_for(&self, service: &str) -> Option<&User> {
        self.user.as_ref().filter(|_| self.service == service)
    }
}

/// Written beside the file and then moved over it, so a crash part of the way leaves the old one whole.
fn write_replacing(path: &Path, body: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("partial");
    std::fs::write(&partial, body)?;
    std::fs::rename(&partial, path)
}

/// As [write_replacing], readable by this user only. On Windows the folder under `%APPDATA%` is already the
/// user's own.
fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("partial");
    let _ = std::fs::remove_file(&partial);
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&partial)?;
        file.write_all(body)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&partial, body)?;
    std::fs::rename(&partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own for each test, under the temporary folder, emptied first.
    fn places(name: &str) -> Places {
        let folder = std::env::temp_dir().join(format!(
            "noctorium-account-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&folder);
        Places::at(folder)
    }

    fn user() -> User {
        User {
            id: 7,
            email: "robin@example.test".into(),
            display_name: "Robin Vale".into(),
            avatar_url: None,
        }
    }

    #[test]
    fn without_a_keyring_the_token_is_kept_in_a_file() {
        let places = places("token");
        assert_eq!(load_token(&places, "http://localhost:3000"), None);
        let kept = save_token(&places, "http://localhost:3000", "secret-token").unwrap();
        assert!(matches!(&kept, Kept::File(path, _) if path.ends_with("sign-in.json")));
        assert_eq!(kept.note(), None);
        let (token, again) = load_token(&places, "http://localhost:3000").unwrap();
        assert_eq!(token, "secret-token");
        assert_eq!(again, kept);
        // A token for one service is not offered to another.
        assert_eq!(load_token(&places, api_live()), None);
    }

    fn api_live() -> &'static str {
        crate::api::LIVE
    }

    #[cfg(unix)]
    #[test]
    fn the_token_file_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let places = places("private");
        save_token(&places, "s", "t").unwrap();
        let mode = std::fs::metadata(places.token_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn signing_out_forgets_the_token() {
        let places = places("sign-out");
        let service = "http://localhost:3000";
        save_token(&places, service, "secret-token").unwrap();
        sign_out(&places, service);
        assert_eq!(load_token(&places, service), None);
    }

    #[test]
    fn settings_read_back_as_written() {
        let places = places("settings-round-trip");
        let mut settings = Settings::default();
        settings.signed_in(
            &Session {
                token: "secret-token".into(),
                user: user(),
            },
            "http://localhost:3000",
        );
        settings.save(&places).unwrap();
        let again = Settings::load(&places);
        assert_eq!(again, settings);
        // The token is never in the settings, which are not kept as carefully.
        assert!(!std::fs::read_to_string(places.settings_file())
            .unwrap()
            .contains("secret-token"));
    }

    #[test]
    fn settings_survive_a_missing_or_broken_file() {
        let places = places("settings");
        assert_eq!(Settings::load(&places), Settings::default());
        std::fs::create_dir_all(&places.config).unwrap();
        std::fs::write(places.settings_file(), "{ not json").unwrap();
        assert_eq!(Settings::load(&places), Settings::default());
        // A field from a later version, and one missing, are both fine.
        std::fs::write(
            places.settings_file(),
            r#"{"email":"a@b.test","colour":"violet"}"#,
        )
        .unwrap();
        assert_eq!(Settings::load(&places).email, "a@b.test");
    }

    #[test]
    fn the_user_is_only_remembered_for_their_own_service() {
        let mut settings = Settings::default();
        settings.signed_in(
            &Session {
                token: "t".into(),
                user: user(),
            },
            "http://localhost:3000",
        );
        assert_eq!(settings.user_for("http://localhost:3000"), Some(&user()));
        assert_eq!(settings.user_for(api_live()), None);
    }
}
