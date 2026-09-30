// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! `syzygyd`: serve the user's calendars, tasks and contacts on the session
//! bus, from where cosmic-pim keeps them.
//!
//! Logging goes to stderr, filtered by `SYZYGY_LOG` (for example
//! `SYZYGY_LOG=debug`). The bus starts it on demand through the service file
//! in `data/`, and it exits when its bus connection closes, so it never
//! outlives the session.

use std::process::ExitCode;

use syzygy_proto::BUS_NAME;
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;
use zbus::fdo::{RequestNameFlags, RequestNameReply};

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_env("SYZYGY_LOG").unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();

    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(argument) = std::env::args().nth(1) {
        return Err(format!("syzygyd takes no arguments, not {argument}").into());
    }

    let options = syzygyd::Options::from_environment();
    tracing::info!(
        calendars = %options.calendars.display(),
        contacts = %options.contacts.display(),
        index = %options.index.display(),
        "opening"
    );
    let connection = zbus::connection::Builder::session()?.build().await?;
    let mut service = syzygyd::serve(&connection, options).await?;

    // Claimed only once everything is exported, and never queued behind
    // another owner: two daemons would both write the same files.
    match connection
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into())
        .await?
    {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {}
        RequestNameReply::Exists | RequestNameReply::InQueue => {
            return Err(format!("{BUS_NAME} is already owned; another syzygyd is running").into());
        }
    }
    tracing::info!("serving {BUS_NAME}");

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
        () = connection.closed() => tracing::info!("the bus connection closed"),
        () = service.stopped() => return Err("the store worker stopped".into()),
    }
    tracing::info!("bye");
    Ok(())
}
