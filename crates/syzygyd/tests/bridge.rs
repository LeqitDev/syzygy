// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Phase 5's gate: online accounts from COSMIC Accounts, linked, kept in
//! tokens, and let go of, with a stand-in for COSMIC Accounts on the bus and
//! a recording server standing in for the provider's.

mod common;

use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use common::cosmic_accounts::{Answer, CosmicAccounts, Spec};
use common::servers::Recorder;
use common::{Data, Harness, PrivateBus};
use syzygy_client::{Account, AuthKind, Error};

const LINKED: &str = "cosmic-accounts-a1";

fn google(endpoint: &Recorder) -> Spec {
    Spec {
        id: "a1",
        provider: "google",
        email: "alice@example.com",
        services: vec!["Calendar", "Contacts", "Email"],
        endpoint: endpoint.url(),
    }
}

fn token(value: &str, lasts: Duration) -> Answer {
    Answer::Token(value.to_owned(), (Utc::now() + lasts).timestamp())
}

struct Setup {
    harness: Harness,
    accounts: CosmicAccounts,
    server: Recorder,
}

impl Setup {
    async fn start(answer: Answer) -> Self {
        let bus = PrivateBus::start();
        let accounts = CosmicAccounts::serve(&bus, answer).await;
        let server = Recorder::serve();
        let harness = Harness::start_on(bus, Data::new()).await;
        Self {
            harness,
            accounts,
            server,
        }
    }

    /// Waits until the account list satisfies `ready`, and returns it.
    async fn accounts_until(&self, ready: impl Fn(&[Account]) -> bool) -> Vec<Account> {
        let deadline = tokio::time::Instant::now() + StdDuration::from_secs(10);
        loop {
            let accounts = self.harness.client.accounts().await.unwrap();
            if ready(&accounts) {
                return accounts;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the accounts never got there: {accounts:?}"
            );
            tokio::time::sleep(StdDuration::from_millis(50)).await;
        }
    }

    /// Waits until the provider's server saw `authorization`.
    async fn server_sees(&self, authorization: &str) {
        let deadline = tokio::time::Instant::now() + StdDuration::from_secs(10);
        while !self
            .server
            .authorizations()
            .iter()
            .any(|seen| seen == authorization)
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the server never saw {authorization}: {:?}",
                self.server.authorizations()
            );
            tokio::time::sleep(StdDuration::from_millis(50)).await;
        }
    }
}

#[tokio::test]
async fn an_online_account_is_linked_and_its_token_used() {
    let setup = Setup::start(token("token-1", Duration::hours(1))).await;
    setup.accounts.add(google(&setup.server)).await;

    let accounts = setup
        .accounts_until(|accounts| accounts.iter().any(|a| a.id == LINKED))
        .await;
    let linked = accounts.iter().find(|a| a.id == LINKED).unwrap();
    assert_eq!(linked.provider, "google");
    assert_eq!(linked.auth, AuthKind::Oauth);
    assert_eq!(linked.managed_by, "dev.edfloreshz.Accounts");
    assert_eq!(linked.username, "alice@example.com");
    assert_eq!(linked.url, setup.server.url());
    assert!(linked.enabled);
    assert_eq!(setup.accounts.asked()[0], "calendar");

    // The first pass goes to the published endpoint, with the token COSMIC
    // Accounts handed over.
    setup.server_sees("Bearer token-1").await;

    // Nothing but the access token was stored.
    let stored =
        std::fs::read_to_string(setup.harness.data.path().join("config/accounts.toml")).unwrap();
    assert!(!stored.contains("token-1"), "{stored}");
}

#[tokio::test]
async fn a_token_about_to_expire_is_replaced() {
    // Five minutes left is inside the ten the bridge renews ahead.
    let setup = Setup::start(token("token-1", Duration::minutes(5))).await;
    setup.accounts.add(google(&setup.server)).await;
    setup
        .accounts_until(|accounts| accounts.iter().any(|a| a.id == LINKED))
        .await;

    // Until then it renews on every look, as five minutes stay too few.
    let before = setup.accounts.calls();
    setup.accounts.answer(token("token-2", Duration::hours(1)));
    let deadline = tokio::time::Instant::now() + StdDuration::from_secs(5);
    while setup.accounts.calls() <= before {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the token was not renewed"
        );
        tokio::time::sleep(StdDuration::from_millis(50)).await;
    }
    // A fresh token stays until it is near its end: the asking stops.
    let mut last = setup.accounts.calls();
    loop {
        tokio::time::sleep(StdDuration::from_millis(800)).await;
        let now = setup.accounts.calls();
        if now == last {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "tokens are still being asked for"
        );
        last = now;
    }

    setup.harness.client.sync(Some(LINKED)).await.unwrap();
    setup.server_sees("Bearer token-2").await;
}

#[tokio::test]
async fn a_refused_token_links_nothing_and_says_why() {
    let setup = Setup::start(Answer::Denied).await;
    setup.accounts.add(google(&setup.server)).await;

    let deadline = tokio::time::Instant::now() + StdDuration::from_secs(10);
    let status = loop {
        let status = setup.harness.client.sync_status().await.unwrap();
        if let Some(status) = status.into_iter().find(|s| s.account == LINKED) {
            break status;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no status for the refused account"
        );
        tokio::time::sleep(StdDuration::from_millis(50)).await;
    };
    assert!(status.error.starts_with("COSMIC Accounts: "), "{status:?}");
    assert!(setup.harness.client.accounts().await.unwrap().is_empty());

    // Allowed later, it is linked then.
    setup.accounts.answer(token("token-1", Duration::hours(1)));
    setup
        .accounts_until(|accounts| accounts.iter().any(|a| a.id == LINKED))
        .await;
}

#[tokio::test]
async fn an_account_removed_in_cosmic_accounts_goes_here_too() {
    let setup = Setup::start(token("token-1", Duration::hours(1))).await;
    setup.accounts.add(google(&setup.server)).await;
    setup
        .accounts_until(|accounts| accounts.iter().any(|a| a.id == LINKED))
        .await;

    setup.accounts.remove("a1").await;
    setup.accounts_until(<[Account]>::is_empty).await;
}

#[tokio::test]
async fn a_linked_account_is_changed_in_cosmic_accounts_only() {
    let setup = Setup::start(token("token-1", Duration::hours(1))).await;
    setup.accounts.add(google(&setup.server)).await;
    setup
        .accounts_until(|accounts| accounts.iter().any(|a| a.id == LINKED))
        .await;
    let client = &setup.harness.client;

    let refused = [
        client.remove_account(LINKED, false).await.unwrap_err(),
        client.set_account_enabled(LINKED, false).await.unwrap_err(),
        client
            .set_account_password(LINKED, "hunter2")
            .await
            .unwrap_err(),
    ];
    for error in refused {
        assert!(matches!(error, Error::ReadOnly(_)), "{error:?}");
    }
    assert_eq!(client.accounts().await.unwrap().len(), 1);
}

#[tokio::test]
async fn accounts_cosmic_pim_cannot_sync_are_left_alone() {
    let setup = Setup::start(token("token-1", Duration::hours(1))).await;
    // Microsoft's calendars need Microsoft Graph, which cosmic-pim does not
    // speak; mail-only accounts have nothing to sync here.
    let mut microsoft = google(&setup.server);
    microsoft.provider = "microsoft";
    setup.accounts.add(microsoft).await;
    let mut mail_only = google(&setup.server);
    mail_only.id = "a2";
    mail_only.services = vec!["Email"];
    setup.accounts.add(mail_only).await;

    tokio::time::sleep(StdDuration::from_secs(1)).await;
    assert!(setup.harness.client.accounts().await.unwrap().is_empty());
    assert_eq!(
        setup.accounts.calls(),
        0,
        "no token is asked for what is not linked"
    );
}
