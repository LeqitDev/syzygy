// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Writes: items put and removed, series edited, collections made and
//! renamed.
//!
//! Every item write goes the same way. The disk is rescanned first, so the
//! write finds the item where it is now. Then, inside cosmic-pim's
//! `save_and_queue`, under the lock its sync takes for the collection:
//!
//! 1. The file is read afresh: its size and mtime first, then its bytes. A
//!    write landing in between can then only make the tokens disagree,
//!    which refuses the write; the other order could pass stale bytes with a
//!    fresh token and overwrite the newer file.
//! 2. The bytes are checked against the revision the caller named.
//! 3. The new content goes through cosmic-pim's `atomic::write` with the
//!    token from step 1. A writer that does not take the lock (an app saving
//!    through `Store`) and slips in before the rename makes that write fail
//!    rather than be overwritten; cosmic-pim keeps the incoming version beside
//!    the file as a `.conflict` copy.
//!
//! `save_and_queue` then queues an upload or a deletion for a collection
//! bound to an account, and does nothing for a local one. Afterwards the disk
//! is rescanned again, and what changed goes back to be announced, so the
//! watcher's own rescan a moment later finds nothing new and a write is
//! announced once.
//!
//! `Put` writes the caller's text as it is. It does not go through
//! cosmic-pim's model, which patches only the properties it models, so a
//! client changing, say, `STATUS` would find its change dropped. The text is
//! the whole file, as `Get` handed it out, so a client keeps whatever shares
//! the file with its item.

use std::path::Path;

use chrono::{DateTime, Utc};
use cosmic_pim_caldav::{VdirStore, feed};
use cosmic_pim_core::StoreError;
use cosmic_pim_core::atomic::{self, FileState};
use cosmic_pim_core::ical::{Removal, parse_ics, parse_todos, remove_by_uid};
use cosmic_pim_core::model::{CalendarMeta, DEFAULT_CALENDAR_COLOR, Rgb};
use cosmic_pim_core::store::{SplitOutcome, vdir};
use cosmic_pim_core::vcard::{parse_vcards, split_vcards};
use syzygy_proto::{CollectionKind, Error};

use crate::catalog::{Changes, Lookup, revision};
use crate::worker::State;

/// An edit to a recurring event, at one of its instances.
#[derive(Clone, Copy, Debug)]
pub enum SeriesEdit {
    /// Delete the instance.
    Exclude,
    /// Delete the instance and all that follow.
    Truncate,
    /// End the series before the instance and start a new one there.
    Split,
    /// Undo the override of the instance.
    DeleteOverride,
}

/// What a write did.
pub struct Written<T> {
    /// What the write answers with.
    pub value: T,
    /// Everything the rescans found, the write included, to announce.
    pub changes: Changes,
    /// Whether an upload or a deletion was queued for the server, which a
    /// sync pass should come along to take.
    pub queued: bool,
}

/// What a series edit left.
pub struct SeriesOutcome {
    /// The UID of the new series a split started, if it started one.
    pub successor: Option<String>,
    /// The revision of the edited file, or empty if it is gone.
    pub revision: String,
}

/// A file as the write found it.
struct Before {
    state: FileState,
    bytes: Vec<u8>,
}

impl State {
    /// Writes `text` as the file holding `uid`: a new file when
    /// `if_revision` is empty, otherwise the file `uid` is in, if it is still
    /// at that revision. Returns the new revision.
    pub fn put(
        &mut self,
        kind: CollectionKind,
        collection: &str,
        uid: &str,
        text: &str,
        if_revision: &str,
    ) -> Result<Written<String>, Error> {
        let mut changes = self.refresh();
        let meta = self.writable(kind, collection)?.clone();

        let incoming = uids_in(kind, text);
        if !incoming.iter().any(|u| u == uid) {
            return Err(Error::InvalidData(format!(
                "the text holds no {} with UID {uid}",
                item_noun(kind)
            )));
        }

        let file_name = match self.catalog.locate(kind, collection, uid) {
            Ok(located) if if_revision.is_empty() => {
                return Err(Error::Conflict(format!(
                    "{uid} is already in {collection}, at revision {}",
                    located.revision
                )));
            }
            Ok(located) => located.file_name,
            Err(Lookup::NoItem) if if_revision.is_empty() => new_file_name(&meta.path, uid, kind),
            Err(Lookup::NoItem | Lookup::NoCollection) => return Err(no_item(uid, collection)),
        };

        let path = meta.path.join(&file_name);
        let mut refusal = None;
        let written =
            cosmic_pim_sync::save_and_queue(&self.root(kind), collection, &[&file_name], || {
                let before = read(&path)?;
                let check =
                    check_revision(before.as_ref(), if_revision, uid, collection).and_then(|()| {
                        let residents = before
                            .as_ref()
                            .and_then(|b| std::str::from_utf8(&b.bytes).ok())
                            .map(|text| uids_in(kind, text))
                            .unwrap_or_default();
                        match incoming
                            .iter()
                            .find(|u| *u != uid && !residents.contains(u))
                        {
                            Some(stranger) => Err(Error::InvalidData(format!(
                                "the text also holds UID {stranger}, which is not in {uid}'s file"
                            ))),
                            None => Ok(()),
                        }
                    });
                if let Err(error) = check {
                    return refuse(&mut refusal, error);
                }
                atomic::write(&path, text, before.map(|b| b.state))?;
                Ok(())
            });
        let ((), queued) = settle(written, refusal)?;

        changes.extend(self.refresh());
        Ok(Written {
            value: revision(text.as_bytes()),
            changes,
            queued,
        })
    }

    /// Removes `uid` from its file, and the file with it if nothing else is
    /// in it, if the file is still at `if_revision`.
    pub fn remove(
        &mut self,
        kind: CollectionKind,
        collection: &str,
        uid: &str,
        if_revision: &str,
    ) -> Result<Written<()>, Error> {
        if if_revision.is_empty() {
            return Err(Error::InvalidArgument(
                "a removal names the revision it removes from".into(),
            ));
        }
        let mut changes = self.refresh();
        self.writable(kind, collection)?;
        let located = self
            .catalog
            .locate(kind, collection, uid)
            .map_err(|_| no_item(uid, collection))?;

        let path = located.path;
        let mut refusal = None;
        let written = cosmic_pim_sync::save_and_queue(
            &self.root(kind),
            collection,
            &[&located.file_name],
            || {
                let before = read(&path)?;
                if let Err(error) = check_revision(before.as_ref(), if_revision, uid, collection) {
                    return refuse(&mut refusal, error);
                }
                // Checked above: the revision named a file that is there.
                let Some(before) = before else {
                    return refuse(&mut refusal, no_item(uid, collection));
                };
                let Ok(text) = std::str::from_utf8(&before.bytes) else {
                    return refuse(
                        &mut refusal,
                        Error::InvalidData(format!("{} is not UTF-8", path.display())),
                    );
                };
                match without(kind, text, uid) {
                    Without::NotThere => refuse(&mut refusal, no_item(uid, collection)),
                    Without::Rest(rest) => {
                        atomic::write(&path, &rest, Some(before.state))?;
                        Ok(())
                    }
                    Without::Nothing => {
                        // No atomic unlink-if-unchanged exists; this is the
                        // same last look `atomic::write` takes before its
                        // rename.
                        if atomic::state_of(&path)? != Some(before.state) {
                            return refuse(&mut refusal, moved_on(uid, collection));
                        }
                        std::fs::remove_file(&path)?;
                        Ok(())
                    }
                }
            },
        );
        let ((), queued) = settle(written, refusal)?;

        changes.extend(self.refresh());
        Ok(Written {
            value: (),
            changes,
            queued,
        })
    }

    /// Edits the series `uid` at the instance `instance`, through cosmic-pim's
    /// store, if its file is still at `if_revision`.
    pub fn edit_series(
        &mut self,
        edit: SeriesEdit,
        calendar: &str,
        uid: &str,
        instance: DateTime<Utc>,
        if_revision: &str,
    ) -> Result<Written<SeriesOutcome>, Error> {
        let mut changes = self.refresh();
        self.writable(CollectionKind::Calendar, calendar)?;
        let located = self
            .catalog
            .locate(CollectionKind::Calendar, calendar, uid)
            .map_err(|_| no_item(uid, calendar))?;

        let root = self.root(CollectionKind::Calendar);
        let path = located.path.clone();
        let store = &mut self.store;
        let mut refusal = None;
        let written =
            cosmic_pim_sync::save_and_queue(&root, calendar, &[&located.file_name], || {
                let before = read(&path)?;
                if let Err(error) = check_revision(before.as_ref(), if_revision, uid, calendar) {
                    return refuse(&mut refusal, error);
                }
                match edit {
                    SeriesEdit::Exclude => store
                        .exclude_occurrence(calendar, uid, instance)
                        .map(|()| None),
                    SeriesEdit::Truncate => {
                        store.truncate_series(calendar, uid, instance).map(|_| None)
                    }
                    SeriesEdit::Split => {
                        store
                            .split_series(calendar, uid, instance)
                            .map(|outcome| match outcome {
                                SplitOutcome::Split(successor) => Some(*successor),
                                SplitOutcome::WholeSeries => None,
                            })
                    }
                    SeriesEdit::DeleteOverride => {
                        match store.event_instance(calendar, uid, Some(instance))? {
                            Some(over) if over.recurrence_id.is_some() => {
                                store.delete_override(&over).map(|()| None)
                            }
                            _ => refuse(
                                &mut refusal,
                                Error::NotFound(format!(
                                    "{uid} has no override of the instance at {instance}"
                                )),
                            ),
                        }
                    }
                }
            });
        let (successor, mut queued) = settle(written, refusal)?;

        // The new series is a file of its own, which `save_and_queue` could
        // not be told about beforehand. A sync pass cannot take a file it has
        // never seen for its own, so queueing it second leaves no gap.
        if let Some(successor) = &successor {
            match cosmic_pim_sync::queue_save(&root, calendar, &successor.file_name) {
                Ok(was_queued) => queued |= was_queued,
                Err(error) => tracing::warn!(
                    %error,
                    uid = successor.uid,
                    "the new series is saved but not queued for upload"
                ),
            }
        }

        changes.extend(self.refresh());
        let revision = std::fs::read(&located.path)
            .map(|bytes| revision(&bytes))
            .unwrap_or_default();
        Ok(Written {
            value: SeriesOutcome {
                successor: successor.map(|event| event.uid),
                revision,
            },
            changes,
            queued,
        })
    }

    /// Creates a local collection and returns its id.
    pub fn create_collection(
        &mut self,
        kind: CollectionKind,
        name: &str,
        color: &str,
    ) -> Result<(String, Changes), Error> {
        let name = collection_name(name)?;
        let color = if color.is_empty() {
            DEFAULT_CALENDAR_COLOR
        } else {
            parse_color(color)?
        };
        let created = match kind {
            CollectionKind::Calendar => self.store.create_calendar(name, color),
            CollectionKind::AddressBook => vdir::create_collection(&self.root(kind), name, color),
        };
        let meta = created.map_err(|error| Error::Failed(error.to_string()))?;
        Ok((meta.id, self.refresh()))
    }

    /// Renames and recolors a collection; an empty `color` keeps its own.
    pub fn update_collection(
        &mut self,
        kind: CollectionKind,
        id: &str,
        name: &str,
        color: &str,
    ) -> Result<Changes, Error> {
        let mut changes = self.refresh();
        let mut meta = self.writable(kind, id)?.clone();
        let name = collection_name(name)?;
        let color = if color.is_empty() {
            meta.color
        } else {
            parse_color(color)?
        };
        let updated = match kind {
            CollectionKind::Calendar => self.store.update_calendar(id, name, color),
            CollectionKind::AddressBook => {
                name.clone_into(&mut meta.name);
                meta.color = color;
                meta.save_meta().map_err(StoreError::from)
            }
        };
        updated.map_err(|error| Error::Failed(error.to_string()))?;
        changes.extend(self.refresh());
        Ok(changes)
    }

    /// Deletes a local collection, or a feed subscription, with everything
    /// in it. One bound to an account is refused: the next sync would only
    /// bring it back, and cosmic-pim cannot delete it on the server.
    pub fn delete_collection(&mut self, kind: CollectionKind, id: &str) -> Result<Changes, Error> {
        let mut changes = self.refresh();
        let meta = self
            .catalog
            .meta(kind, id)
            .ok_or_else(|| crate::worker::not_found_collection(kind, id))?
            .clone();
        let bound = !feed::is_feed(&meta.path)
            && !cosmic_pim_caldav::is_local_only(&meta.path)
            && VdirStore::open(meta.clone()).is_ok_and(|store| store.href().is_some());
        if bound {
            return Err(Error::ReadOnly(format!(
                "{} syncs with an account; remove the account, or the collection on the server",
                meta.name
            )));
        }
        std::fs::remove_dir_all(&meta.path).map_err(|error| {
            Error::Failed(format!("cannot delete {}: {error}", meta.path.display()))
        })?;
        changes.extend(self.refresh());
        Ok(changes)
    }

    /// Makes a feed subscription, not fetched yet, and returns its id and
    /// directory.
    pub fn subscribe(
        &mut self,
        name: &str,
        url: &str,
        color: &str,
    ) -> Result<(String, std::path::PathBuf), Error> {
        let name = collection_name(name)?;
        let color = if color.is_empty() {
            DEFAULT_CALENDAR_COLOR
        } else {
            parse_color(color)?
        };
        let meta = feed::subscribe(&self.root(CollectionKind::Calendar), name, url, color, None)
            .map_err(|error| {
                Error::InvalidArgument(format!("cannot subscribe to “{url}”: {error}"))
            })?;
        Ok((meta.id, meta.path))
    }

    fn writable(&self, kind: CollectionKind, id: &str) -> Result<&CalendarMeta, Error> {
        let meta = self
            .catalog
            .meta(kind, id)
            .ok_or_else(|| crate::worker::not_found_collection(kind, id))?;
        if meta.read_only {
            return Err(Error::ReadOnly(format!("{} is read-only", meta.name)));
        }
        Ok(meta)
    }
}

/// Reads a file's token, then its bytes; `None` if it isn't there.
fn read(path: &Path) -> Result<Option<Before>, StoreError> {
    let Some(state) = atomic::state_of(path)? else {
        return Ok(None);
    };
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(Before { state, bytes })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Whether the file is as the caller last saw it: absent for a creation, at
/// `if_revision` otherwise.
fn check_revision(
    before: Option<&Before>,
    if_revision: &str,
    uid: &str,
    collection: &str,
) -> Result<(), Error> {
    match (before, if_revision.is_empty()) {
        (None, true) => Ok(()),
        (Some(_), true) => Err(Error::Conflict(format!(
            "a file for {uid} appeared in {collection} meanwhile"
        ))),
        (None, false) => Err(no_item(uid, collection)),
        (Some(before), false) if revision(&before.bytes) == if_revision => Ok(()),
        (Some(_), false) => Err(moved_on(uid, collection)),
    }
}

/// Keeps the real reason a write was refused, and hands `save_and_queue` a
/// stand-in error so it neither writes nor queues.
fn refuse<T>(refusal: &mut Option<Error>, error: Error) -> Result<T, StoreError> {
    *refusal = Some(error);
    Err(StoreError::Io(std::io::Error::other("refused")))
}

/// What a `save_and_queue` came to: the write's value and whether it was
/// queued for upload, or why there was no write.
fn settle<T>(
    written: cosmic_pim_sync::Result<cosmic_pim_sync::Saved<T>>,
    refusal: Option<Error>,
) -> Result<(T, bool), Error> {
    if let Some(refusal) = refusal {
        return Err(refusal);
    }
    let saved = written.map_err(|error| match error {
        cosmic_pim_sync::Error::Store(StoreError::Conflict { target, conflict }) => {
            Error::Conflict(format!(
                "{} changed while it was being written; the version sent was kept as {}",
                target.display(),
                conflict.display()
            ))
        }
        cosmic_pim_sync::Error::Store(StoreError::ReadOnly(name)) => {
            Error::ReadOnly(format!("{name} is read-only"))
        }
        other => Error::Failed(other.to_string()),
    })?;
    let queued = match saved.queued {
        Ok(queued) => queued,
        Err(error) => {
            // On disk, and staying there; the next write or sync pass that
            // queues this file takes it along.
            tracing::warn!(%error, "saved, but not queued for upload");
            false
        }
    };
    Ok((saved.value, queued))
}

/// The UIDs of the items in `text`, each once.
fn uids_in(kind: CollectionKind, text: &str) -> Vec<String> {
    let mut uids: Vec<String> = match kind {
        CollectionKind::Calendar => parse_ics(text, "", "")
            .into_iter()
            .map(|event| event.uid)
            .chain(parse_todos(text, "", "").into_iter().map(|todo| todo.uid))
            .collect(),
        CollectionKind::AddressBook => parse_vcards(text, "", "")
            .into_iter()
            .map(|card| card.uid)
            .collect(),
    };
    uids.sort();
    uids.dedup();
    uids
}

/// What is left of a file without one of its items.
#[derive(Debug, PartialEq, Eq)]
enum Without {
    /// The rest of the file, to write back.
    Rest(String),
    /// Nothing: the file goes.
    Nothing,
    /// The item wasn't in the file.
    NotThere,
}

/// `text` without the item `uid`.
fn without(kind: CollectionKind, text: &str, uid: &str) -> Without {
    match kind {
        CollectionKind::Calendar => {
            for component in ["VEVENT", "VTODO"] {
                match remove_by_uid(text, component, uid) {
                    Removal::Rewritten(rest) => return Without::Rest(rest),
                    Removal::Emptied => return Without::Nothing,
                    Removal::NotFound => {}
                }
            }
            Without::NotThere
        }
        CollectionKind::AddressBook => {
            // As `ContactStore::delete` does it: every card that is not this
            // one stays, including cards without a UID.
            let (gone, kept): (Vec<String>, Vec<String>) =
                split_vcards(text).into_iter().partition(|card| {
                    parse_vcards(card, "", "")
                        .first()
                        .is_some_and(|parsed| parsed.uid == uid)
                });
            if gone.is_empty() {
                Without::NotThere
            } else if kept.is_empty() {
                Without::Nothing
            } else {
                Without::Rest(kept.concat())
            }
        }
    }
}

/// A file name for a new item: its UID when that makes a safe one, as
/// cosmic-pim names files, otherwise a hash of it; never one already taken.
fn new_file_name(dir: &Path, uid: &str, kind: CollectionKind) -> String {
    let extension = match kind {
        CollectionKind::Calendar => "ics",
        CollectionKind::AddressBook => "vcf",
    };
    let safe = !uid.is_empty()
        && uid.len() <= 200
        && !uid.starts_with('.')
        && uid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.@+".contains(c));
    let stem = if safe {
        uid.to_owned()
    } else {
        revision(uid.as_bytes())
    };
    let mut name = format!("{stem}.{extension}");
    let mut n = 2;
    while dir.join(&name).exists() {
        name = format!("{stem}-{n}.{extension}");
        n += 1;
    }
    name
}

fn collection_name(name: &str) -> Result<&str, Error> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::InvalidArgument("a collection needs a name".into()));
    }
    Ok(name)
}

fn parse_color(color: &str) -> Result<Rgb, Error> {
    Rgb::parse(color)
        .ok_or_else(|| Error::InvalidArgument(format!("“{color}” is not a color (#rrggbb)")))
}

fn item_noun(kind: CollectionKind) -> &'static str {
    match kind {
        CollectionKind::Calendar => "event or task",
        CollectionKind::AddressBook => "contact",
    }
}

fn no_item(uid: &str, collection: &str) -> Error {
    Error::NotFound(format!("no item {uid} in {collection}"))
}

fn moved_on(uid: &str, collection: &str) -> Error {
    Error::Conflict(format!(
        "the file holding {uid} in {collection} changed since that revision"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_TASKS: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VTODO\r\nUID:a\r\nSUMMARY:A\r\nEND:VTODO\r\nBEGIN:VTODO\r\nUID:b\r\nSUMMARY:B\r\nX-KEEP:me\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

    #[test]
    fn removing_one_record_keeps_the_rest_as_written() {
        let Without::Rest(rest) = without(CollectionKind::Calendar, TWO_TASKS, "a") else {
            panic!("task b should be left");
        };
        assert_eq!(uids_in(CollectionKind::Calendar, &rest), ["b"]);
        assert!(rest.contains("X-KEEP:me\r\n"));
        assert_eq!(
            without(CollectionKind::Calendar, &rest, "b"),
            Without::Nothing
        );
        assert_eq!(
            without(CollectionKind::Calendar, TWO_TASKS, "c"),
            Without::NotThere
        );
    }

    #[test]
    fn removing_one_card_keeps_the_others_byte_for_byte() {
        let ada = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:ada\r\nFN:Ada\r\nEND:VCARD\r\n";
        let bob = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:bob\r\nFN:Bob\r\nX-KEEP:me\r\nEND:VCARD\r\n";
        let both = format!("{ada}{bob}");
        assert_eq!(
            without(CollectionKind::AddressBook, &both, "ada"),
            Without::Rest(bob.to_owned())
        );
        assert_eq!(
            without(CollectionKind::AddressBook, bob, "bob"),
            Without::Nothing
        );
    }

    #[test]
    fn file_names_are_uids_when_safe_and_never_taken() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            new_file_name(dir.path(), "a1@example.com", CollectionKind::Calendar),
            "a1@example.com.ics"
        );
        std::fs::write(dir.path().join("a1@example.com.ics"), "").unwrap();
        assert_eq!(
            new_file_name(dir.path(), "a1@example.com", CollectionKind::Calendar),
            "a1@example.com-2.ics"
        );
        let odd = new_file_name(dir.path(), "../../etc/passwd", CollectionKind::AddressBook);
        assert!(!odd.contains('/'), "{odd}");
        assert_eq!(Path::new(&odd).extension(), Some("vcf".as_ref()));
        assert!(!new_file_name(dir.path(), ".hidden", CollectionKind::Calendar).starts_with('.'));
    }
}
