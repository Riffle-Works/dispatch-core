//! Files the Overseer never reads outside a project, whoever allows it:
//! known places and names of keys, passwords and sign-ins. Decided from the
//! resolved path alone; a file's content is never looked at.

use std::path::Path;

/// Folders that hold keys and sign-ins, whatever the file in them.
const FOLDERS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".password-store",
    ".terraform.d",
    "keychains",
    "keyrings",
];
/// The same, inside `.config`.
const CONFIG_FOLDERS: &[&str] = &["gh", "gcloud", "op"];
const NAMES: &[&str] = &[
    ".netrc",
    "_netrc",
    ".npmrc",
    ".pypirc",
    ".pgpass",
    ".git-credentials",
    ".credentials.json",
    ".terraformrc",
    ".vault-token",
    ".my.cnf",
    ".s3cfg",
    ".boto",
    ".claude.json",
    "auth.json",
    // Browsers' saved passwords and cookies.
    "login data",
    "logins.json",
    "key4.db",
    "cookies",
    "cookies.sqlite",
];
/// Names that start with one of these: `.env.local`, `credentials.toml`.
const STARTS: &[&str] = &[
    ".env",
    "credentials",
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
];
const EXTENSIONS: &[&str] = &[
    "env",
    "pem",
    "key",
    "p8",
    "p12",
    "pfx",
    "ppk",
    "jks",
    "keystore",
    "kdbx",
    "keychain",
    "keychain-db",
];

/// Whether `real`, a resolved path, is where credentials are kept. Case is
/// ignored, as macOS and Windows ignore it.
pub fn held_in(real: &Path) -> bool {
    let parts: Vec<String> = real
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    let Some((name, folders)) = parts.split_last() else {
        return false;
    };
    let extension = Path::new(name).extension().and_then(|e| e.to_str());
    folders.iter().any(|f| FOLDERS.contains(&f.as_str()))
        || folders
            .windows(2)
            .any(|w| w[0] == ".config" && CONFIG_FOLDERS.contains(&w[1].as_str()))
        || NAMES.contains(&name.as_str())
        || STARTS.iter().any(|s| name.starts_with(s))
        || extension.is_some_and(|e| EXTENSIONS.contains(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_sign_ins_are_known_by_where_they_are() {
        for path in [
            "/u/me/.ssh/config",
            "/u/me/.SSH/known_hosts",
            "/u/me/.aws/credentials",
            "/u/me/Library/Keychains/login.keychain-db",
            "/u/me/.config/gh/hosts.yml",
            "/u/me/Documents/.env",
            "/u/me/Documents/.env.local",
            "/u/me/Documents/prod.env",
            "/u/me/Downloads/server.PEM",
            "/u/me/Desktop/id_ed25519",
            "/u/me/.netrc",
            "/u/me/.cargo/credentials.toml",
            "/u/me/.vault-token",
            "/u/me/.claude/.credentials.json",
        ] {
            assert!(held_in(Path::new(path)), "{path}");
        }
        for path in [
            "/u/me/Documents/dispatch-features-and-bugs.md",
            "/u/me/Documents/environment.md",
            "/u/me/Documents/keys.md",
            "/u/me/.config/starship.toml",
            "/u/me/gh/notes.md",
        ] {
            assert!(!held_in(Path::new(path)), "{path}");
        }
    }
}
