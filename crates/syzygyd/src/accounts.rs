// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Accounts, kept where cosmic-pim keeps them: `accounts.toml` for what they
//! are, the keyring (or cosmic-pim's encrypted fallback) for their secrets.
//! Slate, Circle and Envelope read the same file, so an account added here
//! is theirs too, and theirs are here.
//!
//! Everything here blocks, on the file's lock and on the keyring; the bus
//! runs it on blocking threads. The store is this module's own handle, apart
//! from the one sync passes use, so changing an account never waits for a
//! pass to finish its network round.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use cosmic_pim_accounts::{AccountStore, Registry};
use cosmic_pim_caldav::VdirStore;
use cosmic_pim_core::store::vdir;
use syzygy_proto::{Account, AuthKind, Error, Provider};

/// Account changes, over a store of their own.
pub struct Accounts {
    store: Mutex<AccountStore>,
    providers: PathBuf,
    roots: [PathBuf; 2],
}

impl Accounts {
    /// Accounts over `store`, making collections under the daemon's roots.
    pub fn new(store: AccountStore, options: &crate::Options) -> Self {
        Self {
            store: Mutex::new(store),
            providers: options.providers.clone(),
            roots: [options.calendars.clone(), options.contacts.clone()],
        }
    }

    /// Every account, as `accounts.toml` has them now.
    pub fn list(&self) -> Result<Vec<Account>, Error> {
        let mut store = self.store();
        store.reload().map_err(failed)?;
        Ok(store.accounts().iter().map(wire_account).collect())
    }

    /// The providers an account can be made for.
    pub fn providers(&self) -> Vec<Provider> {
        let registry = Registry::load_from(&self.providers);
        let usable: Vec<String> = registry.usable().iter().map(|p| p.id.clone()).collect();
        registry
            .all()
            .into_iter()
            .map(|provider| Provider {
                id: provider.id.clone(),
                name: provider.name.clone(),
                auth: if provider.oauth.is_some() {
                    AuthKind::Oauth
                } else {
                    AuthKind::Password
                },
                usable: usable.contains(&provider.id),
                hint: provider.hint.clone().unwrap_or_default(),
            })
            .collect()
    }

    /// Adds a password account and returns its id.
    pub fn add_password(
        &self,
        provider: &str,
        display_name: &str,
        url: &str,
        username: &str,
        password: &str,
    ) -> Result<String, Error> {
        let username = username.trim();
        if username.is_empty() || password.is_empty() {
            return Err(Error::InvalidArgument(
                "an account needs a user name and a password".into(),
            ));
        }
        let mut account = if provider.is_empty() {
            let url = url.trim();
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err(Error::InvalidArgument(format!(
                    "“{url}” is not an http or https URL"
                )));
            }
            cosmic_pim_accounts::Account::new(username, url, username)
        } else {
            let registry = Registry::load_from(&self.providers);
            let found = registry
                .get(provider)
                .ok_or_else(|| Error::NotFound(format!("no provider {provider}")))?;
            if found.oauth.is_some() {
                return Err(Error::InvalidArgument(format!(
                    "{} signs in with OAuth: add it in COSMIC Accounts, and syzygy links it",
                    found.name
                )));
            }
            let account = found.account_for(username);
            if account.url.is_empty() {
                return Err(Error::InvalidArgument(format!(
                    "{} offers no calendars or contacts to sync",
                    found.name
                )));
            }
            account
        };
        if !display_name.trim().is_empty() {
            display_name.trim().clone_into(&mut account.display_name);
        }
        let id = account.id.clone();
        self.store().add(account, password).map_err(failed)?;
        Ok(id)
    }

    /// Replaces an account's password.
    pub fn set_password(&self, id: &str, password: &str) -> Result<(), Error> {
        refuse_linked(id)?;
        if password.is_empty() {
            return Err(Error::InvalidArgument("an empty password".into()));
        }
        let mut store = self.store();
        store.reload().map_err(failed)?;
        if store.get(id).is_none() {
            return Err(no_account(id));
        }
        store.set_password(id, password).map_err(failed)
    }

    /// Turns syncing an account on or off.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), Error> {
        refuse_linked(id)?;
        self.store().set_enabled(id, enabled).map_err(failed)
    }

    /// Removes an account and its secret, and either keeps its collections
    /// as local ones or deletes them.
    pub fn remove(&self, id: &str, keep_copies: bool) -> Result<(), Error> {
        refuse_linked(id)?;
        let mut store = self.store();
        store.reload().map_err(failed)?;
        let account = store.get(id).cloned().ok_or_else(|| no_account(id))?;
        store.remove(id).map_err(failed)?;
        drop(store);
        release_collections(&self.roots, &account, keep_copies);
        Ok(())
    }

    fn store(&self) -> std::sync::MutexGuard<'_, AccountStore> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Lets go of the collections a removed account was bound to: keeps them as
/// local ones, or deletes them.
pub fn release_collections(
    roots: &[PathBuf],
    account: &cosmic_pim_accounts::Account,
    keep_copies: bool,
) {
    for root in roots {
        for (path, href) in bound_collections(root) {
            if !account.collections.contains_key(&href) {
                continue;
            }
            let done = if keep_copies {
                // The binding stays in the sidecar; the marker stops
                // anything from queueing, and what is queued already has no
                // account left to push it.
                cosmic_pim_caldav::mark_local_only(&path)
            } else {
                std::fs::remove_dir_all(&path)
            };
            if let Err(error) = done {
                tracing::warn!(path = %path.display(), %error, "cannot let go of a collection");
            }
        }
    }
}

/// The collections under `root` bound to a server, with the href each is
/// bound to.
pub fn bound_collections(root: &Path) -> Vec<(PathBuf, String)> {
    vdir::collections(root)
        .into_iter()
        .filter_map(|meta| {
            let path = meta.path.clone();
            let store = VdirStore::open(meta).ok()?;
            Some((path, store.href()?.to_owned()))
        })
        .collect()
}

/// Which account each bound href belongs to, as `accounts.toml` says; a
/// read of the file alone, which touches no secret.
pub fn owners(accounts: &Path, secrets: &Path) -> BTreeMap<String, String> {
    let secrets = cosmic_pim_accounts::SecretStore::open_envelope_only("cosmic-pim", secrets);
    let Ok(store) = AccountStore::open(accounts, secrets) else {
        return BTreeMap::new();
    };
    store
        .accounts()
        .iter()
        .flat_map(|account| {
            account
                .collections
                .keys()
                .map(|href| (href.clone(), account.id.clone()))
        })
        .collect()
}

fn wire_account(account: &cosmic_pim_accounts::Account) -> Account {
    Account {
        id: account.id.clone(),
        display_name: account.display_name.clone(),
        provider: account.provider.clone().unwrap_or_default(),
        url: account.url.clone(),
        username: account.username.clone(),
        auth: if account.is_oauth() {
            AuthKind::Oauth
        } else {
            AuthKind::Password
        },
        enabled: account.enabled,
        managed_by: if crate::bridge::is_linked(&account.id) {
            crate::bridge::COSMIC_ACCOUNTS.to_owned()
        } else {
            String::new()
        },
    }
}

/// Linked accounts are COSMIC Accounts' to change.
fn refuse_linked(id: &str) -> Result<(), Error> {
    if crate::bridge::is_linked(id) {
        return Err(Error::ReadOnly(format!(
            "{id} comes from COSMIC Accounts; change or remove it there"
        )));
    }
    Ok(())
}

fn failed(error: cosmic_pim_accounts::Error) -> Error {
    match error {
        cosmic_pim_accounts::Error::UnknownAccount(id) => no_account(&id),
        other => Error::Failed(other.to_string()),
    }
}

fn no_account(id: &str) -> Error {
    Error::NotFound(format!("no account {id}"))
}
