// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Listings that keep themselves current.
//!
//! A view is a stream of whole listings: the first as it is now, then a
//! fresh one after each change to what it covers. An app keeps the latest
//! and shows it, and never matches a [`Change`] to a listing itself.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use chrono::NaiveDate;
use futures_util::{FutureExt, Stream, StreamExt};

use crate::{
    Change, Client, Collection, CollectionKind, ContactDate, ContactSummary, Error, ItemKind,
    ItemRef, Occurrence, TodoSummary,
};

/// A view: every listing of what it covers, the first as it is now, then
/// one after each change to it. A listing that fails comes as an `Err`, and
/// the view goes on to the next change. The stream ends if the bus
/// connection does.
pub type Live<T> = Pin<Box<dyn Stream<Item = Result<Arc<[T]>, Error>> + Send>>;

impl Client {
    /// The occurrences overlapping the local dates `from` up to, not
    /// including, `to`, in the calendars named or in all, as
    /// [`Self::occurrences`] gives them, kept current.
    ///
    /// They come in an agenda's order: by the day they start on, all-day
    /// ones first within a day, then by start.
    pub async fn watch_agenda(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        calendars: &[&str],
    ) -> Result<Live<Occurrence>, Error> {
        let filter = Filter::new(calendars);
        let client = self.clone();
        let names = filter.names.clone();
        Ok(watch(
            self.changes().await?,
            move |change| match change {
                Change::Items {
                    kind: CollectionKind::Calendar,
                    collection,
                    added,
                    modified,
                    removed,
                } => {
                    filter.covers(collection) && any_of(ItemKind::Event, [added, modified, removed])
                }
                Change::Collections | Change::Timezone(_) => true,
                _ => false,
            },
            move || {
                let client = client.clone();
                let names = names.clone();
                async move {
                    let calendars: Vec<&str> = names.iter().map(String::as_str).collect();
                    let mut occurrences = client.occurrences(from, to, &calendars).await?;
                    occurrences.sort_by(|a, b| agenda_key(a).cmp(&agenda_key(b)));
                    Ok(occurrences)
                }
            },
        ))
    }

    /// The tasks in the calendars named or in all, as [`Self::todos`] gives
    /// them, kept current.
    pub async fn watch_todos(&self, calendars: &[&str]) -> Result<Live<TodoSummary>, Error> {
        let filter = Filter::new(calendars);
        let client = self.clone();
        let names = filter.names.clone();
        Ok(watch(
            self.changes().await?,
            move |change| match change {
                Change::Items {
                    kind: CollectionKind::Calendar,
                    collection,
                    added,
                    modified,
                    removed,
                } => {
                    filter.covers(collection) && any_of(ItemKind::Todo, [added, modified, removed])
                }
                Change::Collections | Change::Timezone(_) => true,
                _ => false,
            },
            move || {
                let client = client.clone();
                let names = names.clone();
                async move {
                    let calendars: Vec<&str> = names.iter().map(String::as_str).collect();
                    client.todos(&calendars).await
                }
            },
        ))
    }

    /// The contacts and groups in the address books named or in all, as
    /// [`Self::contacts`] gives them, kept current.
    pub async fn watch_contacts(&self, books: &[&str]) -> Result<Live<ContactSummary>, Error> {
        let filter = Filter::new(books);
        let client = self.clone();
        let names = filter.names.clone();
        Ok(watch(
            self.changes().await?,
            move |change| match change {
                Change::Items {
                    kind: CollectionKind::AddressBook,
                    collection,
                    ..
                } => filter.covers(collection),
                Change::Collections => true,
                _ => false,
            },
            move || {
                let client = client.clone();
                let names = names.clone();
                async move {
                    let books: Vec<&str> = names.iter().map(String::as_str).collect();
                    client.contacts(&books).await
                }
            },
        ))
    }

    /// The birthdays and anniversaries on the dates `from` up to, not
    /// including, `to`, in the address books named or in all, as
    /// [`Self::dates`] gives them, kept current.
    pub async fn watch_dates(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        books: &[&str],
    ) -> Result<Live<ContactDate>, Error> {
        let filter = Filter::new(books);
        let client = self.clone();
        let names = filter.names.clone();
        Ok(watch(
            self.changes().await?,
            move |change| match change {
                Change::Items {
                    kind: CollectionKind::AddressBook,
                    collection,
                    ..
                } => filter.covers(collection),
                Change::Collections => true,
                _ => false,
            },
            move || {
                let client = client.clone();
                let names = names.clone();
                async move {
                    let books: Vec<&str> = names.iter().map(String::as_str).collect();
                    client.dates(from, to, &books).await
                }
            },
        ))
    }

    /// Every calendar and address book, as [`Self::collections`] gives them,
    /// kept current.
    pub async fn watch_collections(&self) -> Result<Live<Collection>, Error> {
        let client = self.clone();
        Ok(watch(
            self.changes().await?,
            |change| matches!(change, Change::Collections),
            move || {
                let client = client.clone();
                async move { client.collections().await }
            },
        ))
    }
}

/// The collections a view covers: those named, or all when none are.
#[derive(Clone)]
struct Filter {
    names: Vec<String>,
}

impl Filter {
    fn new(names: &[&str]) -> Self {
        Self {
            names: names.iter().map(|&name| name.to_owned()).collect(),
        }
    }

    fn covers(&self, collection: &str) -> bool {
        self.names.is_empty() || self.names.iter().any(|name| name == collection)
    }
}

fn any_of<const N: usize>(kind: ItemKind, lists: [&Vec<ItemRef>; N]) -> bool {
    lists
        .iter()
        .flat_map(|refs| refs.iter())
        .any(|item| item.kind == kind)
}

/// An agenda's order: day, all-day first, start, then whatever tells two
/// occurrences apart, so the order is the same on every listing.
fn agenda_key(
    occurrence: &Occurrence,
) -> (
    NaiveDate,
    bool,
    chrono::NaiveDateTime,
    &str,
    &str,
    &str,
    Option<chrono::DateTime<chrono::Utc>>,
) {
    let start = occurrence.start.local();
    (
        start.date(),
        !matches!(occurrence.start, crate::When::Date(_)),
        start,
        &occurrence.summary,
        &occurrence.calendar,
        &occurrence.uid,
        occurrence.recurrence_id,
    )
}

/// A view over `changes`, already subscribed: `list` now, then again after
/// each change `relevant` accepts. Changes already queued when one arrives
/// are taken with it, so a burst, such as a sync pass, is one listing.
fn watch<T, R, L, F>(
    changes: Pin<Box<dyn Stream<Item = Change> + Send>>,
    relevant: R,
    list: L,
) -> Live<T>
where
    T: Send + Sync + 'static,
    R: Fn(&Change) -> bool + Send + 'static,
    L: FnMut() -> F + Send + 'static,
    F: Future<Output = Result<Vec<T>, Error>> + Send,
{
    struct State<R, L> {
        changes: Pin<Box<dyn Stream<Item = Change> + Send>>,
        relevant: R,
        list: L,
        listed: bool,
    }

    let state = State {
        changes,
        relevant,
        list,
        listed: false,
    };
    Box::pin(futures_util::stream::unfold(
        state,
        |mut state| async move {
            if state.listed {
                loop {
                    let change = state.changes.next().await?;
                    if (state.relevant)(&change) {
                        break;
                    }
                }
                while let Some(Some(_)) = state.changes.next().now_or_never() {}
            }
            state.listed = true;
            let listing = (state.list)().await.map(Arc::from);
            Some((listing, state))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send<T: Send>(_: &T) {}

    /// Apps hand these futures to `tokio::spawn` and iced, which need them
    /// `Send`; this fails to compile if one is not.
    #[allow(dead_code)]
    fn futures_are_send(client: &Client) {
        let day = NaiveDate::default();
        send(&client.watch_agenda(day, day, &[]));
        send(&client.watch_todos(&[]));
        send(&client.watch_contacts(&[]));
        send(&client.watch_dates(day, day, &[]));
        send(&client.watch_collections());
    }
}
