// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! A stand-in for COSMIC Accounts (`dev.edfloreshz.Accounts`): the manager,
//! and accounts with their credentials and endpoints, as its daemon serves
//! them, with tokens, consent and the account list in the test's hands.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use zbus::Connection;
use zbus::fdo::RequestNameFlags;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use super::PrivateBus;

const MANAGER: &str = "/dev/edfloreshz/Accounts/Manager";

/// What a test says about one account.
#[derive(Clone, Debug)]
pub struct Spec {
    pub id: &'static str,
    pub provider: &'static str,
    pub email: &'static str,
    pub services: Vec<&'static str>,
    pub endpoint: String,
}

/// What `GetAccessToken` answers.
#[derive(Clone, Debug)]
pub enum Answer {
    /// A token and its expiry, in unix seconds.
    Token(String, i64),
    /// The user said no.
    Denied,
}

struct Shared {
    accounts: Mutex<Vec<Spec>>,
    answer: Mutex<Answer>,
    asked: Mutex<Vec<String>>,
    calls: AtomicUsize,
}

struct Manager(Arc<Shared>);

#[zbus::interface(name = "dev.edfloreshz.Accounts.Manager")]
impl Manager {
    fn list_accounts(&self) -> Vec<OwnedObjectPath> {
        self.0
            .accounts
            .lock()
            .unwrap()
            .iter()
            .map(|spec| path(spec.id))
            .collect()
    }

    #[zbus(signal)]
    async fn account_added(
        emitter: &SignalEmitter<'_>,
        account: ObjectPath<'_>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn account_removed(
        emitter: &SignalEmitter<'_>,
        account: ObjectPath<'_>,
    ) -> zbus::Result<()>;
}

struct Account {
    shared: Arc<Shared>,
    id: &'static str,
}

impl Account {
    fn spec(&self) -> Spec {
        self.shared
            .accounts
            .lock()
            .unwrap()
            .iter()
            .find(|spec| spec.id == self.id)
            .cloned()
            .expect("the account is listed")
    }
}

#[zbus::interface(name = "dev.edfloreshz.Accounts.Account")]
impl Account {
    #[zbus(property)]
    fn id(&self) -> String {
        self.id.to_owned()
    }

    #[zbus(property)]
    fn provider_id(&self) -> String {
        self.spec().provider.to_owned()
    }

    #[zbus(property)]
    fn display_name(&self) -> String {
        format!("{} ({})", self.spec().provider, self.spec().email)
    }

    #[zbus(property)]
    fn identity(&self) -> String {
        self.spec().email.to_owned()
    }

    #[zbus(property)]
    fn email(&self) -> String {
        self.spec().email.to_owned()
    }

    // The interface macro wants `&self`; every stand-in account is enabled.
    #[allow(clippy::unused_self)]
    #[zbus(property)]
    fn enabled(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn enabled_services(&self) -> Vec<String> {
        self.spec()
            .services
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    }
}

struct Credentials(Arc<Shared>);

#[zbus::interface(name = "dev.edfloreshz.Accounts.Credentials")]
impl Credentials {
    fn get_access_token(&self, service: String) -> zbus::fdo::Result<(String, i64)> {
        self.0.calls.fetch_add(1, Ordering::SeqCst);
        self.0.asked.lock().unwrap().push(service);
        match self.0.answer.lock().unwrap().clone() {
            Answer::Token(token, expiry) => Ok((token, expiry)),
            Answer::Denied => Err(zbus::fdo::Error::AccessDenied(
                "the user did not allow it".into(),
            )),
        }
    }
}

struct CalendarEndpoint(Arc<Shared>, &'static str);

#[zbus::interface(name = "dev.edfloreshz.Accounts.Endpoint.Calendar")]
impl CalendarEndpoint {
    #[zbus(property)]
    fn uri(&self) -> String {
        endpoint(&self.0, self.1)
    }
}

struct ContactsEndpoint(Arc<Shared>, &'static str);

#[zbus::interface(name = "dev.edfloreshz.Accounts.Endpoint.Contacts")]
impl ContactsEndpoint {
    #[zbus(property)]
    fn uri(&self) -> String {
        endpoint(&self.0, self.1)
    }
}

fn endpoint(shared: &Shared, id: &str) -> String {
    shared
        .accounts
        .lock()
        .unwrap()
        .iter()
        .find(|spec| spec.id == id)
        .map(|spec| spec.endpoint.clone())
        .unwrap_or_default()
}

fn path(id: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(format!("/dev/edfloreshz/Accounts/Account/{id}")).unwrap()
}

/// The stand-in, on a bus, under the real name.
pub struct CosmicAccounts {
    connection: Connection,
    shared: Arc<Shared>,
}

impl CosmicAccounts {
    pub async fn serve(bus: &PrivateBus, answer: Answer) -> Self {
        let connection = bus.connect().await;
        let shared = Arc::new(Shared {
            accounts: Mutex::new(Vec::new()),
            answer: Mutex::new(answer),
            asked: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
        });
        connection
            .object_server()
            .at(MANAGER, Manager(Arc::clone(&shared)))
            .await
            .unwrap();
        connection
            .request_name_with_flags(
                "dev.edfloreshz.Accounts",
                RequestNameFlags::DoNotQueue.into(),
            )
            .await
            .unwrap();
        Self { connection, shared }
    }

    /// Adds an account, as signing in in COSMIC Accounts does.
    pub async fn add(&self, spec: Spec) {
        let id = spec.id;
        self.shared.accounts.lock().unwrap().push(spec);
        let server = self.connection.object_server();
        let at = path(id);
        let account = Account {
            shared: Arc::clone(&self.shared),
            id,
        };
        server.at(&at, account).await.unwrap();
        server
            .at(&at, Credentials(Arc::clone(&self.shared)))
            .await
            .unwrap();
        server
            .at(&at, CalendarEndpoint(Arc::clone(&self.shared), id))
            .await
            .unwrap();
        server
            .at(&at, ContactsEndpoint(Arc::clone(&self.shared), id))
            .await
            .unwrap();
        let emitter = SignalEmitter::new(&self.connection, MANAGER).unwrap();
        Manager::account_added(&emitter, at.as_ref()).await.unwrap();
    }

    /// Removes an account, as removing it in COSMIC Accounts does.
    pub async fn remove(&self, id: &str) {
        self.shared
            .accounts
            .lock()
            .unwrap()
            .retain(|spec| spec.id != id);
        let at = path(id);
        let server = self.connection.object_server();
        let _ = server.remove::<Account, _>(&at).await;
        let _ = server.remove::<Credentials, _>(&at).await;
        let _ = server.remove::<CalendarEndpoint, _>(&at).await;
        let _ = server.remove::<ContactsEndpoint, _>(&at).await;
        let emitter = SignalEmitter::new(&self.connection, MANAGER).unwrap();
        Manager::account_removed(&emitter, at.as_ref())
            .await
            .unwrap();
    }

    /// What `GetAccessToken` answers from now on.
    pub fn answer(&self, answer: Answer) {
        *self.shared.answer.lock().unwrap() = answer;
    }

    /// How often a token was asked for.
    pub fn calls(&self) -> usize {
        self.shared.calls.load(Ordering::SeqCst)
    }

    /// The services tokens were asked for, in order.
    pub fn asked(&self) -> Vec<String> {
        self.shared.asked.lock().unwrap().clone()
    }
}
