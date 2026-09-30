// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Events, tasks and contacts read and edited field by field, with the
//! `model` feature.
//!
//! The types are syzygy's own. Underneath, items are parsed and patched with
//! cosmic-pim's readers and writers, which change the lines of the fields an
//! edit changed and leave every other byte of the file as it was.

use crate::{Client, Error};

/// How many times an edit is made again on what is there now, after a
/// write refused because the file changed since it was read.
const ATTEMPTS: usize = 5;

/// Awaits `attempt`, an async block that reads, edits and writes, again while
/// its write is refused with a conflict, up to [`ATTEMPTS`] times in all.
///
/// A macro over async blocks rather than a function taking an async closure:
/// the futures of async closures that borrow their captures are not `Send`
/// as rustc checks it today, and apps spawn these futures.
macro_rules! retry {
    ($attempt:expr) => {{
        let mut left = $crate::model::ATTEMPTS;
        loop {
            match $attempt.await {
                Err($crate::Error::Conflict(_)) if left > 1 => left -= 1,
                result => break result,
            }
        }
    }};
}

mod calendar;
mod contacts;
mod convert;
mod tasks;
mod types;

pub use types::*;

impl Client {
    /// The timezone `syzygyd` reads local dates in, for building
    /// [`Time::Zoned`] values the user means as local.
    pub async fn local_timezone(&self) -> Result<Tz, Error> {
        let name = self.timezone().await?;
        name.parse().map_err(|_| {
            Error::InvalidData(format!(
                "syzygyd reads dates in “{name}”, which is no timezone"
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send<T: Send>(_: &T) {}

    /// Apps hand these futures to `tokio::spawn` and iced, which need them
    /// `Send`; this fails to compile if one is not.
    #[allow(dead_code)]
    fn futures_are_send(client: &Client, occurrence: &crate::Occurrence, event: &Event) {
        send(&client.event("c", "u"));
        send(&client.event_at(occurrence));
        send(&client.create_event("c", event));
        send(&client.edit_event("c", "u", |_| {}));
        send(&client.edit_occurrence(occurrence, Scope::ThisAndFollowing, |_| {}));
        send(&client.remove_event("c", "u"));
        send(&client.remove_occurrence(occurrence, Scope::This));
        send(&client.revert_occurrence(occurrence));
        send(&client.local_timezone());
        send(&client.todo("c", "u"));
        send(&client.create_todo("c", &Todo::new("t")));
        send(&client.edit_todo("c", "u", |_| {}));
        send(&client.set_todo_done("c", "u", true));
        send(&client.remove_todo("c", "u"));
        send(&client.contact("b", "u"));
        send(&client.create_contact("b", &Contact::new("n")));
        send(&client.edit_contact("b", "u", |_| {}));
        send(&client.remove_contact("b", "u"));
        send(&client.group("b", "u"));
        send(&client.create_group("b", &Group::new("n")));
        send(&client.edit_group("b", "u", |_| {}));
        send(&client.contact_photo("b", "u"));
        send(&client.set_contact_photo("b", "u", &[], "image/png"));
        send(&client.remove_contact_photo("b", "u"));
    }
}
