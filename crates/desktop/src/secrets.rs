//! Sign-ins kept in the system's keyring (Secret Service, Credential Manager, Keychain).

use relay_core::{APP_ID, Secrets, SecretsError};
use rune::credentials::Credentials;

pub struct Keyring {
    store: Credentials,
    /// Tells apart the sign-ins of relays kept in different folders.
    scope: String,
}

impl Keyring {
    /// `scope` is empty for the usual folders, and names the folder otherwise.
    pub fn new(scope: String) -> Keyring {
        Keyring {
            store: Credentials::system(),
            scope,
        }
    }

    fn service(&self, name: &str) -> String {
        match self.scope.as_str() {
            "" => format!("{APP_ID}.{name}"),
            scope => format!("{APP_ID}.{scope}.{name}"),
        }
    }
}

impl Secrets for Keyring {
    fn get(&self, name: &str) -> Result<Option<String>, SecretsError> {
        let found = self.store.read(&self.service(name)).map_err(failed)?;
        Ok(found.and_then(|c| String::from_utf8(c.secret().to_vec()).ok()))
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretsError> {
        self.store
            .write(&self.service(name), name, value.as_bytes())
            .map_err(failed)
    }

    fn delete(&self, name: &str) -> Result<(), SecretsError> {
        self.store
            .delete(&self.service(name))
            .map(|_| ())
            .map_err(failed)
    }
}

fn failed(e: rune::credentials::CredentialError) -> SecretsError {
    eprintln!("relay: keyring: {e}");
    SecretsError(crate::text::keyring_failed(&e))
}
