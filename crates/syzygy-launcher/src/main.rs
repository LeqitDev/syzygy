// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! `syzygy-launcher`: the process pop-launcher starts for the `agenda`,
//! `todo` and `who` plugins. It reads requests from stdin and answers on
//! stdout, one JSON message per line, until told to exit. Logging goes to
//! stderr, filtered by `SYZYGY_LOG`.

use std::path::{Path, PathBuf};

use syzygy_client::Client;
use syzygy_launcher::{Effect, GpuPreference, Plugin, Reply, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tracing_subscriber::EnvFilter;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_env("SYZYGY_LOG").unwrap_or_else(|_| "warn".into()))
        .with_writer(std::io::stderr)
        .init();

    let mut plugin = match Client::connect().await {
        Ok(client) => Some(Plugin::new(client)),
        Err(error) => {
            tracing::error!(%error, "cannot reach syzygyd; answering nothing");
            None
        }
    };

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Ok(Some(line)) = lines.next_line().await {
        let request: Request = match serde_json::from_str(line.trim()) {
            Ok(request) => request,
            Err(error) => {
                tracing::debug!(%error, line, "a request this plugin does not read");
                continue;
            }
        };
        if request == Request::Exit {
            break;
        }
        let searched = matches!(request, Request::Search(_));
        let mut reply = match plugin.as_mut() {
            Some(plugin) => plugin.handle(request).await,
            // Still say a search is over, or the launcher waits for us.
            None if searched => Reply {
                responses: vec![Response::Finished],
                effect: None,
            },
            None => Reply::default(),
        };
        if let Some(effect) = reply.effect.take() {
            reply.responses.extend(carry_out(effect));
        }
        for response in &reply.responses {
            let Ok(mut text) = serde_json::to_string(response) else {
                continue;
            };
            text.push('\n');
            if stdout.write_all(text.as_bytes()).await.is_err() {
                return;
            }
        }
        let _ = stdout.flush().await;
    }
}

/// Does what the plugin asked for outside the protocol, and says what to
/// send because of it.
fn carry_out(effect: Effect) -> Vec<Response> {
    match effect {
        Effect::Open(uri) => {
            // Detached: the handler outlives this query, and the plugin
            // does not wait on it.
            if let Err(error) = std::process::Command::new("xdg-open").arg(&uri).spawn() {
                tracing::warn!(%error, uri, "cannot open");
            }
            Vec::new()
        }
        Effect::CalendarApp => {
            if let Some(path) = calendar_app() {
                vec![Response::DesktopEntry {
                    path,
                    gpu_preference: GpuPreference::Default,
                }]
            } else {
                tracing::warn!("no calendar app is installed");
                vec![Response::Close]
            }
        }
    }
}

/// The desktop entry of the app that opens calendars: the one `xdg-mime`
/// names as the default for `text/calendar`, found in the XDG data
/// directories.
fn calendar_app() -> Option<PathBuf> {
    let output = std::process::Command::new("xdg-mime")
        .args(["query", "default", "text/calendar"])
        .output()
        .ok()?;
    let id = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    if id.is_empty() {
        return None;
    }
    data_dirs()
        .into_iter()
        .map(|dir| dir.join("applications").join(&id))
        .find(|path| path.is_file())
}

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share")));
    let system =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".to_owned());
    home.into_iter()
        .chain(
            system
                .split(':')
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
        )
        .collect()
}
