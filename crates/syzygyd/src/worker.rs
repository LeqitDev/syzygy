// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The store worker: one thread that owns cosmic-pim's calendar store and the
//! catalog, and runs the jobs the bus side sends it one at a time.
//!
//! cosmic-pim is blocking throughout, and its `Store` holds a single SQLite
//! connection, so only one thread at a time may use it. Rather than wrap it in
//! a lock that async tasks would block on, it lives on a thread of its own,
//! and async code hands it closures to run.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::{Datelike, NaiveDate};
use cosmic_pim_core::Store;
use cosmic_pim_core::birthdays;
use cosmic_pim_core::model::{Contact, local_timezone};
use syzygy_proto::{
    Collection, CollectionKind, ContactDate, ContactSummary, DateKind, Error, Item, Occurrence,
    TodoSummary,
};
use tokio::sync::{oneshot, watch};

use crate::Options;
use crate::catalog::{Catalog, Changes, Lookup, revision};
use crate::wire;

type Job = Box<dyn FnOnce(&mut State) + Send>;

/// The async side's way to the worker. Cheap to clone.
#[derive(Clone)]
pub struct Handle {
    jobs: std::sync::mpsc::Sender<Job>,
    generation: watch::Receiver<u64>,
}

impl Handle {
    /// A counter that moves each time the worker finds calendars, tasks or
    /// contacts changed, or the timezone they are read in.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.generation.clone()
    }

    /// Runs `job` on the worker and returns what it returns.
    pub async fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut State) -> T + Send + 'static,
    ) -> Result<T, Error> {
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Box::new(move |state| {
                // The caller may have given up waiting; that's its business.
                let _ = reply.send(job(state));
            }))
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())
    }
}

fn stopped() -> Error {
    Error::Failed("the store worker has stopped".into())
}

/// Starts the worker, opening the store and scanning every collection before
/// it takes its first job. The receiver resolves when the worker thread ends,
/// which it only does if a job panicked.
pub async fn spawn(options: &Options) -> Result<(Handle, oneshot::Receiver<()>), Error> {
    let (jobs, queue) = std::sync::mpsc::channel::<Job>();
    let (opened, open_result) = oneshot::channel();
    let (ended, finished) = oneshot::channel::<()>();
    let (generation, generations) = watch::channel(0u64);
    let options = options.clone();

    std::thread::Builder::new()
        .name("store-worker".into())
        .spawn(move || {
            // Dropped when this thread ends, however it ends.
            let _ended = ended;
            let mut state = match State::open(options, generation) {
                Ok(state) => {
                    let _ = opened.send(Ok(()));
                    state
                }
                Err(error) => {
                    let _ = opened.send(Err(error));
                    return;
                }
            };
            while let Ok(job) = queue.recv() {
                job(&mut state);
            }
        })
        .map_err(|error| Error::Failed(format!("cannot start the store worker: {error}")))?;

    open_result.await.map_err(|_| stopped())??;
    Ok((
        Handle {
            jobs,
            generation: generations,
        },
        finished,
    ))
}

/// What the worker owns.
pub struct State {
    pub(crate) options: Options,
    pub(crate) store: Store,
    pub(crate) catalog: Catalog,
    generation: watch::Sender<u64>,
}

impl State {
    fn open(options: Options, generation: watch::Sender<u64>) -> Result<Self, Error> {
        let store = open_store(&options.calendars, &options.index)?;
        let catalog = Catalog::new(&options.calendars, &options.contacts);
        Ok(Self {
            options,
            store,
            catalog,
            generation,
        })
    }

    /// Every collection, calendars first.
    pub fn collections(&self) -> Vec<Collection> {
        let owners = crate::accounts::owners(&self.options.accounts, &self.options.secrets);
        let owners = &owners;
        [CollectionKind::Calendar, CollectionKind::AddressBook]
            .into_iter()
            .flat_map(|kind| {
                self.catalog
                    .collections(kind)
                    .into_iter()
                    .map(move |meta| wire::collection(kind, meta, owners))
            })
            .collect()
    }

    /// Occurrences overlapping `from..to` in the calendars named, or in all.
    pub fn occurrences(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        calendars: &[String],
    ) -> Result<Vec<Occurrence>, Error> {
        self.check_collections(CollectionKind::Calendar, calendars)?;
        let hidden: HashSet<String> = if calendars.is_empty() {
            HashSet::new()
        } else {
            self.store
                .calendars()
                .iter()
                .map(|meta| meta.id.clone())
                .filter(|id| !calendars.contains(id))
                .collect()
        };
        let local = self.store.local_timezone();
        let occurrences = self
            .store
            .occurrences(from, to, &hidden)
            .map_err(|error| Error::Failed(error.to_string()))?;
        Ok(occurrences
            .iter()
            .map(|occurrence| {
                let revision = self
                    .catalog
                    .revision_of(
                        CollectionKind::Calendar,
                        &occurrence.calendar_id,
                        &occurrence.uid,
                    )
                    .unwrap_or_default();
                wire::occurrence(occurrence, local, revision)
            })
            .collect())
    }

    /// Tasks in the calendars named, or in all, in cosmic-pim's order.
    pub fn todos(&self, calendars: &[String]) -> Result<Vec<TodoSummary>, Error> {
        self.check_collections(CollectionKind::Calendar, calendars)?;
        let local = self.store.local_timezone();
        let mut todos: Vec<_> = self.catalog.todos(calendars).collect();
        todos.sort_by_key(|(todo, _)| todo.sort_key(local));
        Ok(todos
            .into_iter()
            .map(|(todo, revision)| wire::todo(todo, revision))
            .collect())
    }

    /// Contacts and groups in the books named, or in all; only contacts
    /// matching `needle` when there is one.
    pub fn contacts(
        &self,
        books: &[String],
        needle: Option<&str>,
    ) -> Result<Vec<ContactSummary>, Error> {
        self.check_collections(CollectionKind::AddressBook, books)?;
        let mut contacts: Vec<(&Contact, &str)> = self
            .catalog
            .contacts(books)
            .filter(|(card, _)| {
                needle.is_none_or(|needle| {
                    !card.contact.is_group
                        && (card.contact.matches(needle) || card.has_handle(needle))
                })
            })
            .map(|(card, revision)| (&card.contact, revision))
            .collect();
        contacts.sort_by_key(|(contact, _)| contact.sort_key());
        Ok(contacts
            .into_iter()
            .map(|(contact, revision)| wire::contact(contact, revision))
            .collect())
    }

    /// The birthdays and anniversaries in the books named, or in all, that
    /// fall in `from..to`, by date and then name.
    ///
    /// Birthdays are cosmic-pim's, as Slate shows them. Anniversaries follow
    /// the same rules: none before the year it began, and 29 February on 28
    /// February in a common year.
    pub fn dates(
        &self,
        books: &[String],
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Vec<ContactDate>, Error> {
        self.check_collections(CollectionKind::AddressBook, books)?;
        let people: Vec<_> = self
            .catalog
            .contacts(books)
            .map(|(card, _)| card)
            .filter(|card| !card.contact.is_group)
            .collect();
        let born: Vec<Contact> = people
            .iter()
            .filter(|card| {
                card.contact.birthday.is_some() || card.contact.birthday_month_day.is_some()
            })
            .map(|card| card.contact.clone())
            .collect();
        let mut out: Vec<ContactDate> = birthdays::in_range(&born, from, to)
            .into_iter()
            .map(|birthday| ContactDate {
                book: birthday.book_id,
                uid: birthday.uid,
                display_name: birthday.name,
                kind: DateKind::Birthday,
                date: wire::date(birthday.date),
                years: birthday.turns.unwrap_or(-1),
            })
            .collect();
        for card in people {
            let Some(day) = card.anniversary else {
                continue;
            };
            for year in from.year()..=to.year() {
                if day.year().is_some_and(|began| year < began) {
                    continue;
                }
                let Some(date) = day.in_year(year).filter(|date| (from..to).contains(date)) else {
                    continue;
                };
                out.push(ContactDate {
                    book: card.contact.addressbook_id.clone(),
                    uid: card.contact.uid.clone(),
                    display_name: card.contact.label(),
                    kind: DateKind::Anniversary,
                    date: wire::date(date),
                    years: day.year().map_or(-1, |began| year - began),
                });
            }
        }
        // `YYYY-MM-DD` sorts as the dates do.
        out.sort_by(|a, b| {
            (&a.date, &a.display_name, a.kind == DateKind::Anniversary).cmp(&(
                &b.date,
                &b.display_name,
                b.kind == DateKind::Anniversary,
            ))
        });
        Ok(out)
    }

    /// The file holding an item, as it is on disk now.
    pub fn get(&self, kind: CollectionKind, collection: &str, uid: &str) -> Result<Item, Error> {
        let path = self
            .catalog
            .locate(kind, collection, uid)
            .map_err(|lookup| match lookup {
                Lookup::NoCollection => not_found_collection(kind, collection),
                Lookup::NoItem => Error::NotFound(format!("no item {uid} in {collection}")),
            })?
            .path;
        let bytes = std::fs::read(&path).map_err(|error| match error.kind() {
            // Gone since the last rescan; the watcher will say so shortly.
            std::io::ErrorKind::NotFound => {
                Error::NotFound(format!("no item {uid} in {collection}"))
            }
            _ => Error::Failed(format!("cannot read {}: {error}", path.display())),
        })?;
        let revision = revision(&bytes);
        let text = String::from_utf8(bytes)
            .map_err(|_| Error::InvalidData(format!("{} is not UTF-8", path.display())))?;
        Ok(Item { text, revision })
    }

    /// The root of the collections of one kind.
    pub fn root(&self, kind: CollectionKind) -> PathBuf {
        match kind {
            CollectionKind::Calendar => self.options.calendars.clone(),
            CollectionKind::AddressBook => self.options.contacts.clone(),
        }
    }

    /// The IANA name of the timezone local dates are read in.
    pub fn timezone(&self) -> String {
        self.store.local_timezone().name().to_owned()
    }

    /// Brings the index and the catalog up to date with the disk.
    pub fn refresh(&mut self) -> Changes {
        if let Err(error) = self.store.refresh() {
            tracing::warn!(%error, "cannot bring the event index up to date");
        }
        let changes = self.catalog.rescan();
        if !changes.is_empty() {
            self.generation.send_modify(|generation| *generation += 1);
        }
        changes
    }

    /// Re-opens the store if the system timezone is no longer the one it was
    /// opened in, returning the new zone's name. cosmic-pim reads the zone
    /// once, when the store opens, and indexes floating and all-day times in
    /// it.
    pub fn check_timezone(&mut self) -> Option<String> {
        let now = local_timezone();
        if now == self.store.local_timezone() {
            return None;
        }
        match open_store(&self.options.calendars, &self.options.index) {
            Ok(store) => {
                tracing::info!(from = %self.store.local_timezone(), to = %now, "the timezone changed");
                self.store = store;
                self.generation.send_modify(|generation| *generation += 1);
                Some(self.timezone())
            }
            Err(error) => {
                tracing::warn!(%error, "cannot re-open the store in the new timezone");
                None
            }
        }
    }

    fn check_collections(&self, kind: CollectionKind, ids: &[String]) -> Result<(), Error> {
        match ids.iter().find(|id| !self.catalog.contains(kind, id)) {
            Some(id) => Err(not_found_collection(kind, id)),
            None => Ok(()),
        }
    }
}

fn open_store(calendars: &Path, index: &Path) -> Result<Store, Error> {
    Store::open(calendars, index).map_err(|error| {
        Error::Failed(format!(
            "cannot open the calendars at {}: {error}",
            calendars.display()
        ))
    })
}

pub(crate) fn not_found_collection(kind: CollectionKind, id: &str) -> Error {
    let what = match kind {
        CollectionKind::Calendar => "calendar",
        CollectionKind::AddressBook => "address book",
    };
    Error::NotFound(format!("no {what} {id}"))
}
