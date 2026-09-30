// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! `syzygyd`: serve the user's calendars, tasks and contacts on the session
//! bus. Logging goes to stderr, filtered by `SYZYGY_LOG` (for example
//! `SYZYGY_LOG=debug`).

use std::process::ExitCode;

use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_env("SYZYGY_LOG").unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();

    tracing::error!("syzygyd serves nothing yet; the bus interfaces arrive in Phase 1");
    ExitCode::FAILURE
}
