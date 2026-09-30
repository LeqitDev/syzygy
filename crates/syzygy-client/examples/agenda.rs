// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The week ahead, from every calendar, printed again whenever it changes,
//! whoever changed it. Stop it with Ctrl-C.
//!
//! ```sh
//! cargo run -p syzygy-client --example agenda
//! ```

use chrono::{Days, Local};
use futures_util::StreamExt;
use syzygy_client::{Client, Error, When};

#[tokio::main]
async fn main() -> Result<(), Error> {
    // The session bus starts syzygyd if it is not running yet.
    let client = Client::connect().await?;

    // Local dates, read in the timezone syzygyd uses; no calendars named
    // means all of them. The view gives the agenda as it is now, then again
    // after each change to it.
    let today = Local::now().date_naive();
    let mut agenda = client
        .watch_agenda(today, today + Days::new(7), &[])
        .await?;
    while let Some(listing) = agenda.next().await {
        // A listing that failed, say while syzygyd restarts, is reported and
        // the view goes on.
        let occurrences = match listing {
            Ok(occurrences) => occurrences,
            Err(error) => {
                eprintln!("cannot list the agenda: {error}");
                continue;
            }
        };
        println!("--");
        // They come by day, all-day ones first, then by start.
        for occurrence in occurrences.iter() {
            let when = match occurrence.start {
                When::Date(date) => format!("{date}, all day"),
                When::Zoned(time) => time.format("%Y-%m-%d %H:%M").to_string(),
                When::Floating(time) => time.format("%Y-%m-%d %H:%M (floating)").to_string(),
            };
            let place = occurrence
                .location
                .as_ref()
                .map(|location| format!(" @ {location}"))
                .unwrap_or_default();
            println!(
                "{when}  {}{place}  [{}]",
                occurrence.summary, occurrence.calendar
            );
        }
    }
    Ok(())
}
