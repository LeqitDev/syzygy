// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The week ahead, from every calendar.
//!
//! ```sh
//! cargo run -p syzygy-client --example agenda
//! ```

use chrono::{Days, Local, NaiveDate};
use syzygy_client::{Client, Error, When};

#[tokio::main]
async fn main() -> Result<(), Error> {
    // The session bus starts syzygyd if it is not running yet.
    let client = Client::connect().await?;

    // Local dates, read in the timezone syzygyd uses; no calendars named
    // means all of them.
    let today = Local::now().date_naive();
    let week = today + Days::new(7);
    let mut occurrences = client.occurrences(today, week, &[]).await?;
    // They come all-day first, then by start, as one day shows them; a
    // stable sort by day keeps that order within each day.
    occurrences.sort_by_key(|occurrence| day(occurrence.start));
    for occurrence in occurrences {
        let when = match occurrence.start {
            When::Date(date) => format!("{date}, all day"),
            When::Zoned(time) => time.format("%Y-%m-%d %H:%M").to_string(),
            When::Floating(time) => time.format("%Y-%m-%d %H:%M (floating)").to_string(),
        };
        let place = occurrence
            .location
            .map(|location| format!(" @ {location}"))
            .unwrap_or_default();
        println!(
            "{when}  {}{place}  [{}]",
            occurrence.summary, occurrence.calendar
        );
    }
    Ok(())
}

/// The date a start falls on. Zoned times carry the offset of the timezone
/// syzygyd reads dates in, so their own date is the local one.
fn day(when: When) -> NaiveDate {
    match when {
        When::Date(date) => date,
        When::Zoned(time) => time.date_naive(),
        When::Floating(time) => time.date(),
    }
}
