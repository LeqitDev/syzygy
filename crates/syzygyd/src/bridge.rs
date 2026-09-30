// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The bridge to COSMIC Accounts (cosmic-utils/accounts, on the bus as
//! `dev.edfloreshz.Accounts`), where the user signs in to online accounts
//! once for the whole desktop.
//!
//! An account there with its calendar or contacts turned on becomes an
//! account in cosmic-pim's `accounts.toml`, so every cosmic-pim app syncs it,
//! not only `syzygyd`. Its id is the COSMIC Accounts one with a
//! `cosmic-accounts-` prefix, its server is the endpoint COSMIC Accounts
//! publishes, and it signs in with OAuth under the cosmic-pim provider of
//! the same name, which says how to speak DAV to it.
//!
//! No client id and no refresh token ever reach cosmic-pim. The bridge asks
//! COSMIC Accounts for an access token (`Credentials.GetAccessToken`, behind
//! its consent prompt) and stores it as the account's grant, again whenever
//! it is ten minutes from expiring. cosmic-pim's sync uses a stored token as
//! long as it is valid, so it never needs to renew one itself, whoever runs
//! the pass.
//!
//! COSMIC Accounts decides what is linked. An account removed there goes
//! here too, with its collections; one disabled there is disabled here; and
//! `syzygyd` refuses to change or remove a linked account itself.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration as StdDuration;

use chrono::{Duration, TimeZone, Utc};
use cosmic_pim_accounts::{AccountStore, AuthMethod, OAuthCredential, Registry};
use futures_util::{Stream, StreamExt};
use syzygy_proto::Error;
use tokio::sync::watch;
use zbus::Connection;
use zbus::zvariant::OwnedObjectPath;

use crate::sync::Syncer;
use crate::worker::Handle;

/// COSMIC Accounts' name on the bus.
pub const COSMIC_ACCOUNTS: &str = "dev.edfloreshz.Accounts";

/// What linked accounts' ids start with.
const PREFIX: &str = "cosmic-accounts-";

/// How long before a token expires it is replaced.
const RENEW_AHEAD: Duration = Duration::minutes(10);

/// Whether an account is COSMIC Accounts', linked here.
pub fn is_linked(id: &str) -> bool {
    id.starts_with(PREFIX)
}

mod proxies {
    #![allow(missing_docs)]

    use zbus::zvariant::OwnedObjectPath;

    #[zbus::proxy(
        interface = "dev.edfloreshz.Accounts.Manager",
        default_service = "dev.edfloreshz.Accounts",
        default_path = "/dev/edfloreshz/Accounts/Manager"
    )]
    pub trait Manager {
        fn list_accounts(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
        #[zbus(signal)]
        fn account_added(&self, account: OwnedObjectPath) -> zbus::Result<()>;
        #[zbus(signal)]
        fn account_removed(&self, account: OwnedObjectPath) -> zbus::Result<()>;
        #[zbus(signal)]
        fn account_toggled(&self, account: OwnedObjectPath, enabled: bool) -> zbus::Result<()>;
    }

    #[zbus::proxy(
        interface = "dev.edfloreshz.Accounts.Account",
        default_service = "dev.edfloreshz.Accounts"
    )]
    pub trait Account {
        #[zbus(property)]
        fn id(&self) -> zbus::Result<String>;
        #[zbus(property)]
        fn provider_id(&self) -> zbus::Result<String>;
        #[zbus(property)]
        fn display_name(&self) -> zbus::Result<String>;
        #[zbus(property)]
        fn identity(&self) -> zbus::Result<String>;
        #[zbus(property)]
        fn email(&self) -> zbus::Result<String>;
        #[zbus(property)]
        fn enabled(&self) -> zbus::Result<bool>;
        #[zbus(property)]
        fn enabled_services(&self) -> zbus::Result<Vec<String>>;
    }

    #[zbus::proxy(
        interface = "dev.edfloreshz.Accounts.Credentials",
        default_service = "dev.edfloreshz.Accounts"
    )]
    pub trait Credentials {
        fn get_access_token(&self, service: &str) -> zbus::Result<(String, i64)>;
    }

    #[zbus::proxy(
        interface = "dev.edfloreshz.Accounts.Endpoint.Calendar",
        default_service = "dev.edfloreshz.Accounts"
    )]
    pub trait Calendar {
        #[zbus(property)]
        fn uri(&self) -> zbus::Result<String>;
    }

    #[zbus::proxy(
        interface = "dev.edfloreshz.Accounts.Endpoint.Contacts",
        default_service = "dev.edfloreshz.Accounts"
    )]
    pub trait Contacts {
        #[zbus(property)]
        fn uri(&self) -> zbus::Result<String>;
    }
}

use proxies::{AccountProxy, CalendarProxy, ContactsProxy, CredentialsProxy, ManagerProxy};

/// An account in COSMIC Accounts that should be linked here.
#[derive(Clone, Debug)]
struct Remote {
    /// Its object path in COSMIC Accounts.
    path: OwnedObjectPath,
    /// Its id here: the prefix and COSMIC Accounts' id.
    id: String,
    provider: String,
    display_name: String,
    username: String,
    enabled: bool,
    /// Where discovery starts: the calendar endpoint, or the contacts one.
    url: String,
    /// The service its token is asked for.
    service: &'static str,
}

/// The bridge, over an account store of its own.
pub struct Bridge {
    connection: Connection,
    store: Arc<Mutex<AccountStore>>,
    providers: PathBuf,
    roots: [PathBuf; 2],
    syncer: Arc<Syncer>,
    worker: Handle,
    /// The linked accounts as COSMIC Accounts last listed them, by id here.
    linked: Mutex<HashMap<String, Remote>>,
}

impl Bridge {
    /// A bridge writing linked accounts to `store`.
    pub fn new(
        connection: Connection,
        store: AccountStore,
        options: &crate::Options,
        syncer: Arc<Syncer>,
        worker: Handle,
    ) -> Arc<Self> {
        Arc::new(Self {
            connection,
            store: Arc::new(Mutex::new(store)),
            providers: options.providers.clone(),
            roots: [options.calendars.clone(), options.contacts.clone()],
            syncer,
            worker,
            linked: Mutex::new(HashMap::new()),
        })
    }

    /// Follows COSMIC Accounts for as long as the task lives: whenever it is
    /// on the bus, on each change it announces, and every `check`.
    pub async fn run(self: Arc<Self>, mut present: watch::Receiver<bool>, check: StdDuration) {
        let mut announced = self.announcements().await;
        loop {
            if *present.borrow_and_update() {
                if let Err(error) = self.reconcile().await {
                    tracing::warn!(%error, "cannot follow COSMIC Accounts");
                }
                self.keep_tokens().await;
            }
            tokio::select! {
                () = tokio::time::sleep(check) => {}
                Ok(()) = present.changed() => announced = self.announcements().await,
                Some(()) = announced.next() => {}
            }
        }
    }

    /// Links what COSMIC Accounts has, and lets go of what it no longer has.
    async fn reconcile(&self) -> Result<(), Error> {
        let manager = ManagerProxy::new(&self.connection).await?;
        let mut wanted = Vec::new();
        // An account that could not be read may still be there: nothing is
        // let go of on a round that did not see everything.
        let mut complete = true;
        for path in manager.list_accounts().await? {
            match self.remote(path.clone()).await {
                Ok(Some(remote)) => wanted.push(remote),
                Ok(None) => {}
                Err(error) => {
                    complete = false;
                    tracing::warn!(account = %path.as_str(), %error, "cannot read an account");
                }
            }
        }
        *lock(&self.linked) = wanted
            .iter()
            .map(|remote| (remote.id.clone(), remote.clone()))
            .collect();

        let store_changes = {
            let wanted = wanted.clone();
            self.blocking(move |store| {
                store.reload().map_err(failed)?;
                let here: BTreeMap<String, bool> = store
                    .accounts()
                    .iter()
                    .filter(|account| is_linked(&account.id))
                    .map(|account| (account.id.clone(), account.enabled))
                    .collect();
                let mut missing = Vec::new();
                for remote in &wanted {
                    match here.get(&remote.id) {
                        None => missing.push(remote.clone()),
                        Some(&enabled) if enabled != remote.enabled => {
                            store
                                .set_enabled(&remote.id, remote.enabled)
                                .map_err(failed)?;
                        }
                        Some(_) => {}
                    }
                }
                let gone: Vec<cosmic_pim_accounts::Account> = store
                    .accounts()
                    .iter()
                    .filter(|account| {
                        complete
                            && is_linked(&account.id)
                            && !wanted.iter().any(|w| w.id == account.id)
                    })
                    .cloned()
                    .collect();
                for account in &gone {
                    store.remove(&account.id).map_err(failed)?;
                }
                Ok((missing, gone))
            })
            .await?
        };
        let (missing, gone) = store_changes;

        for account in &gone {
            tracing::info!(account = account.id, "removed in COSMIC Accounts");
            crate::accounts::release_collections(&self.roots, account, false);
            self.syncer.forget(&account.id);
        }
        for remote in missing {
            self.link(remote).await;
        }
        if !gone.is_empty() {
            crate::refresh(&self.connection, &self.worker).await;
        }
        Ok(())
    }

    /// The account at `path`, if it should be linked.
    async fn remote(&self, path: OwnedObjectPath) -> zbus::Result<Option<Remote>> {
        let account = AccountProxy::builder(&self.connection)
            .path(path.clone())?
            .build()
            .await?;
        let services: Vec<String> = account
            .enabled_services()
            .await?
            .into_iter()
            .map(|service| service.to_lowercase())
            .collect();
        let calendar = services.iter().any(|s| s == "calendar");
        let contacts = services.iter().any(|s| s == "contacts");
        if !calendar && !contacts {
            return Ok(None);
        }

        let provider = account.provider_id().await?;
        if !self.speaks_dav(&provider) {
            tracing::debug!(
                provider,
                "COSMIC Accounts provider that cosmic-pim cannot sync"
            );
            return Ok(None);
        }

        let url = if calendar {
            CalendarProxy::builder(&self.connection)
                .path(path.clone())?
                .build()
                .await?
                .uri()
                .await?
        } else {
            ContactsProxy::builder(&self.connection)
                .path(path.clone())?
                .build()
                .await?
                .uri()
                .await?
        };
        let email = account.email().await.unwrap_or_default();
        let username = if email.is_empty() {
            account.identity().await.unwrap_or_default()
        } else {
            email
        };
        Ok(Some(Remote {
            id: format!("{PREFIX}{}", account.id().await?),
            path,
            provider,
            display_name: account.display_name().await?,
            username,
            enabled: account.enabled().await?,
            url,
            service: if calendar { "calendar" } else { "contacts" },
        }))
    }

    /// Whether cosmic-pim has a provider of this name that signs in with
    /// OAuth and syncs calendars or contacts over DAV.
    fn speaks_dav(&self, provider: &str) -> bool {
        Registry::load_from(&self.providers)
            .get(provider)
            .is_some_and(|provider| {
                provider.oauth.is_some()
                    && (provider.calendar_url("").is_some() || provider.contacts_url("").is_some())
            })
    }

    /// Adds an account linked to `remote`, once COSMIC Accounts hands over a
    /// token for it, and syncs it.
    async fn link(&self, remote: Remote) {
        let credential = match self.token(&remote).await {
            Ok(credential) => credential,
            Err(error) => {
                self.syncer
                    .note(&remote.id, &format!("COSMIC Accounts: {error}"));
                return;
            }
        };
        let id = remote.id.clone();
        let added = self
            .blocking(move |store| {
                let mut account = cosmic_pim_accounts::Account::new(
                    &remote.display_name,
                    &remote.url,
                    &remote.username,
                );
                account.id.clone_from(&remote.id);
                account.enabled = remote.enabled;
                account.auth = AuthMethod::OAuth;
                store
                    .add_oauth(account, &remote.provider, &credential)
                    .map_err(failed)
            })
            .await;
        match added {
            Ok(()) => {
                tracing::info!(account = id, "linked from COSMIC Accounts");
                let syncer = Arc::clone(&self.syncer);
                tokio::spawn(async move {
                    if let Err(error) = syncer.sync(Some(id)).await {
                        tracing::warn!(%error, "the first pass of a linked account failed");
                    }
                });
            }
            Err(error) => tracing::warn!(account = id, %error, "cannot link an account"),
        }
    }

    /// Replaces the tokens of linked accounts that expire soon.
    async fn keep_tokens(&self) {
        let linked: Vec<Remote> = lock(&self.linked).values().cloned().collect();
        for remote in linked {
            let id = remote.id.clone();
            let stored = self
                .blocking(move |store| store.credential(&id).map_err(failed))
                .await
                .ok()
                .flatten();
            let fresh = stored.as_ref().is_some_and(|stored| {
                stored
                    .expires_at
                    .is_none_or(|expiry| expiry - Utc::now() > RENEW_AHEAD)
            });
            if fresh || stored.is_none() {
                // Not linked yet, or nothing to do.
                continue;
            }
            match self.token(&remote).await {
                Ok(credential) => {
                    let id = remote.id.clone();
                    let stored = self
                        .blocking(move |store| {
                            store.set_credential(&id, &credential).map_err(failed)
                        })
                        .await;
                    if let Err(error) = stored {
                        tracing::warn!(account = remote.id, %error, "cannot store a new token");
                    }
                }
                Err(error) => self
                    .syncer
                    .note(&remote.id, &format!("COSMIC Accounts: {error}")),
            }
        }
    }

    /// A token for `remote`, from COSMIC Accounts. The first time, this waits
    /// for the user to answer its consent prompt.
    async fn token(&self, remote: &Remote) -> Result<OAuthCredential, Error> {
        let credentials = CredentialsProxy::builder(&self.connection)
            .path(remote.path.clone())?
            .build()
            .await?;
        let (access_token, expiry) = credentials.get_access_token(remote.service).await?;
        Ok(OAuthCredential {
            access_token,
            // COSMIC Accounts keeps the refresh token; cosmic-pim is only
            // ever handed the access token, and the bridge renews it.
            refresh_token: None,
            expires_at: (expiry > 0)
                .then(|| Utc.timestamp_opt(expiry, 0).single())
                .flatten(),
            scopes: Vec::new(),
            token_type: "Bearer".to_owned(),
        })
    }

    /// One stream of every change COSMIC Accounts announces, or none while
    /// it is not there.
    async fn announcements(&self) -> std::pin::Pin<Box<dyn Stream<Item = ()> + Send>> {
        let streams = async {
            let manager = ManagerProxy::new(&self.connection).await?;
            let added = manager.receive_account_added().await?.map(|_| ());
            let removed = manager.receive_account_removed().await?.map(|_| ());
            let toggled = manager.receive_account_toggled().await?.map(|_| ());
            zbus::Result::Ok(futures_util::stream::select(
                added,
                futures_util::stream::select(removed, toggled),
            ))
        };
        match streams.await {
            Ok(stream) => Box::pin(stream),
            Err(_) => Box::pin(futures_util::stream::pending()),
        }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut AccountStore) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        // The store is behind a std mutex, held on a blocking thread and
        // never across an await.
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || job(&mut lock(&store)))
            .await
            .map_err(|error| Error::Failed(error.to_string()))?
    }
}

// By value, to fit `map_err`.
#[allow(clippy::needless_pass_by_value)]
fn failed(error: cosmic_pim_accounts::Error) -> Error {
    Error::Failed(error.to_string())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
