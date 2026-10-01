// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The daemon's own map of every item in every collection.
//!
//! cosmic-pim's index covers events only, and its watcher says no more than
//! "something under this root changed". The catalog fills both gaps: it knows
//! which file holds which item, keeps tasks and contacts parsed so listings
//! don't re-read the disk, and turns each rescan into per-item changes.
//!
//! A rescan stats every file and re-reads only those whose modification time
//! or size moved; a file whose bytes turn out unchanged keeps its items. The
//! revision of an item is the hash of the file that holds it, so an item that
//! shares its file with a changed one counts as modified too.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cosmic_pim_core::ical::{parse_ics, parse_todos};
use cosmic_pim_core::model::{CalendarMeta, Contact, Todo};
use cosmic_pim_core::store::{contacts, vdir};
use cosmic_pim_core::vcard::parse_vcards;
use syzygy_format::{CardExtras, Day};
use syzygy_proto::{CollectionKind, ItemKind, ItemRef};

/// The items in one collection that changed in one rescan.
#[derive(Debug, PartialEq, Eq)]
pub struct ItemChanges {
    /// What the collection holds.
    pub kind: CollectionKind,
    /// Its id.
    pub collection: String,
    /// Items that are new.
    pub added: Vec<ItemRef>,
    /// Items whose file changed.
    pub modified: Vec<ItemRef>,
    /// Items that are gone, with their collection if it went too.
    pub removed: Vec<ItemRef>,
}

/// Everything one rescan found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Whether any collection appeared, went, or changed its name, color or
    /// writability.
    pub collections: bool,
    /// Per-collection item changes, calendars first.
    pub items: Vec<ItemChanges>,
}

impl Changes {
    /// Whether the rescan found nothing at all.
    pub fn is_empty(&self) -> bool {
        !self.collections && self.items.is_empty()
    }

    /// Adds what a later rescan found.
    pub fn extend(&mut self, later: Changes) {
        self.collections |= later.collections;
        self.items.extend(later.items);
    }
}

/// Where a lookup ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    /// No collection of that kind and id.
    NoCollection,
    /// The collection exists, but holds no item with that UID.
    NoItem,
}

/// Every collection of both kinds, and what is in them.
pub struct Catalog {
    calendars_root: PathBuf,
    books_root: PathBuf,
    calendars: BTreeMap<String, Collection>,
    books: BTreeMap<String, Collection>,
}

impl Catalog {
    /// A catalog of the collections under the two roots, scanned once.
    pub fn new(calendars_root: &Path, books_root: &Path) -> Self {
        let mut catalog = Self {
            calendars_root: calendars_root.to_path_buf(),
            books_root: books_root.to_path_buf(),
            calendars: BTreeMap::new(),
            books: BTreeMap::new(),
        };
        catalog.rescan();
        catalog
    }

    /// Rescans both roots and reports what changed since the last time.
    pub fn rescan(&mut self) -> Changes {
        let mut changes = Changes::default();
        changes.collections |= rescan_kind(
            CollectionKind::Calendar,
            &vdir::collections(&self.calendars_root),
            &mut self.calendars,
            &mut changes.items,
        );
        changes.collections |= rescan_kind(
            CollectionKind::AddressBook,
            &contacts::books(&self.books_root),
            &mut self.books,
            &mut changes.items,
        );
        changes
    }

    /// The collections of one kind, sorted by name as cosmic-pim sorts them.
    pub fn collections(&self, kind: CollectionKind) -> Vec<&CalendarMeta> {
        let mut metas: Vec<&CalendarMeta> = self.map(kind).values().map(|c| &c.meta).collect();
        metas.sort_by_key(|meta| (meta.name.to_lowercase(), meta.id.clone()));
        metas
    }

    /// Whether a collection of that kind and id exists.
    pub fn contains(&self, kind: CollectionKind, id: &str) -> bool {
        self.map(kind).contains_key(id)
    }

    /// A collection's metadata as of the last rescan.
    pub fn meta(&self, kind: CollectionKind, id: &str) -> Option<&CalendarMeta> {
        self.map(kind).get(id).map(|c| &c.meta)
    }

    /// Every task in the calendars named, or in all when none are, with the
    /// revision of its file.
    pub fn todos<'a>(
        &'a self,
        calendars: &'a [String],
    ) -> impl Iterator<Item = (&'a Todo, &'a str)> {
        self.selected(CollectionKind::Calendar, calendars)
            .flat_map(|c| c.files.values())
            .flat_map(|f| f.todos.iter().map(|todo| (todo, f.revision.as_str())))
    }

    /// Every contact and group in the books named, or in all when none are,
    /// with the revision of its file.
    pub fn contacts<'a>(
        &'a self,
        books: &'a [String],
    ) -> impl Iterator<Item = (&'a Card, &'a str)> {
        self.selected(CollectionKind::AddressBook, books)
            .flat_map(|c| c.files.values())
            .flat_map(|f| f.contacts.iter().map(|card| (card, f.revision.as_str())))
    }

    /// The file that holds item `uid` in collection `id`.
    pub fn locate(&self, kind: CollectionKind, id: &str, uid: &str) -> Result<Located, Lookup> {
        let collection = self.map(kind).get(id).ok_or(Lookup::NoCollection)?;
        let name = collection.by_uid.get(uid).ok_or(Lookup::NoItem)?;
        Ok(Located {
            path: collection.meta.path.join(name),
            file_name: name.clone(),
            revision: collection.files[name].revision.clone(),
        })
    }

    /// The revision of the file holding item `uid` in collection `id`.
    pub fn revision_of(&self, kind: CollectionKind, id: &str, uid: &str) -> Option<&str> {
        let collection = self.map(kind).get(id)?;
        let name = collection.by_uid.get(uid)?;
        Some(collection.files[name].revision.as_str())
    }

    fn map(&self, kind: CollectionKind) -> &BTreeMap<String, Collection> {
        match kind {
            CollectionKind::Calendar => &self.calendars,
            CollectionKind::AddressBook => &self.books,
        }
    }

    fn selected<'a>(
        &'a self,
        kind: CollectionKind,
        ids: &'a [String],
    ) -> impl Iterator<Item = &'a Collection> {
        self.map(kind)
            .iter()
            .filter(move |(id, _)| ids.is_empty() || ids.contains(id))
            .map(|(_, collection)| collection)
    }
}

/// The hash `syzygyd` names a version of a file by: BLAKE3 of its bytes,
/// shortened to 16 hex digits, which is plenty to tell versions of one file
/// apart.
pub fn revision(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex()[..16].to_owned()
}

/// Where an item lives.
#[derive(Debug, PartialEq, Eq)]
pub struct Located {
    /// The file.
    pub path: PathBuf,
    /// Its name within the collection.
    pub file_name: String,
    /// Its revision as of the last rescan.
    pub revision: String,
}

/// One collection and its files, by file name.
struct Collection {
    meta: CalendarMeta,
    files: HashMap<String, File>,
    /// Which file each UID lives in. A UID two files claim resolves to the
    /// first by name, the same way every time; cosmic-pim writes one file
    /// per UID, so it takes an editor or a careless import to get there.
    by_uid: HashMap<String, String>,
}

/// A contact or group as the catalog keeps it.
pub struct Card {
    /// As cosmic-pim reads it, with its `raw` text dropped: a card with a
    /// photo can run to hundreds of kilobytes, and `Get` reads the file
    /// afresh anyway.
    pub contact: Contact,
    /// The usernames and addresses of its social profiles and chat
    /// accounts, lowercased, to search.
    pub handles: Vec<String>,
    /// Its anniversary.
    pub anniversary: Option<Day>,
}

impl Card {
    fn new(contact: Contact, extras: Option<&CardExtras>) -> Self {
        let handles = extras
            .iter()
            .flat_map(|extras| extras.socials.iter().chain(&extras.chats))
            .flat_map(|profile| [&profile.username, &profile.uri])
            .flatten()
            .map(|handle| handle.to_lowercase())
            .collect();
        Self {
            contact,
            handles,
            anniversary: extras.and_then(|extras| extras.anniversary),
        }
    }

    /// Whether one of its handles contains `needle`, ignoring case and a
    /// leading `@`: `@ada` finds the username `ada` too.
    pub fn has_handle(&self, needle: &str) -> bool {
        let needle = needle.trim().trim_start_matches('@').to_lowercase();
        !needle.is_empty() && self.handles.iter().any(|handle| handle.contains(&needle))
    }
}

/// One `.ics` or `.vcf` file and the items in it.
struct File {
    stamp: Stamp,
    revision: String,
    /// UIDs of the VEVENTs, each once however many overrides it has.
    events: Vec<String>,
    todos: Vec<Todo>,
    contacts: Vec<Card>,
}

/// What decides whether a file needs reading again.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl File {
    fn parse(
        kind: CollectionKind,
        collection: &str,
        name: &str,
        text: &str,
    ) -> (Vec<String>, Vec<Todo>, Vec<Card>) {
        match kind {
            CollectionKind::Calendar => {
                let mut events: Vec<String> = Vec::new();
                for event in parse_ics(text, collection, name) {
                    if !events.contains(&event.uid) {
                        events.push(event.uid);
                    }
                }
                (events, parse_todos(text, collection, name), Vec::new())
            }
            CollectionKind::AddressBook => {
                let extras = syzygy_format::read_cards(text);
                let cards = parse_vcards(text, collection, name)
                    .into_iter()
                    .map(|mut contact| {
                        contact.raw = String::new();
                        // By UID, or the only card of a one-card file, as
                        // cosmic-pim finds a card to patch.
                        let found = match extras.as_slice() {
                            [(_, only)] => Some(only),
                            all => all
                                .iter()
                                .find(|(uid, _)| uid.as_deref() == Some(contact.uid.as_str()))
                                .map(|(_, extras)| extras),
                        };
                        Card::new(contact, found)
                    })
                    .collect();
                (Vec::new(), Vec::new(), cards)
            }
        }
    }

    fn items(&self) -> impl Iterator<Item = ItemRef> + '_ {
        let item = |kind, uid: &String| ItemRef {
            kind,
            uid: uid.clone(),
        };
        self.events
            .iter()
            .map(move |uid| item(ItemKind::Event, uid))
            .chain(self.todos.iter().map(move |t| item(ItemKind::Todo, &t.uid)))
            .chain(
                self.contacts
                    .iter()
                    .map(move |c| item(ItemKind::Contact, &c.contact.uid)),
            )
    }
}

impl Collection {
    /// Every item and the revision of the file it is in. A UID claimed by
    /// two files counts once, from the file `Catalog::locate` would pick.
    fn revisions(&self) -> BTreeMap<ItemRef, String> {
        let mut names: Vec<&String> = self.files.keys().collect();
        names.sort();
        let mut out = BTreeMap::new();
        for name in names {
            let file = &self.files[name];
            for item in file.items() {
                out.entry(item).or_insert_with(|| file.revision.clone());
            }
        }
        out
    }

    /// Brings `files` up to date with the directory.
    fn rescan(&mut self, kind: CollectionKind) {
        let extension = match kind {
            CollectionKind::Calendar => "ics",
            CollectionKind::AddressBook => "vcf",
        };
        let entries = match std::fs::read_dir(&self.meta.path) {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(path = %self.meta.path.display(), %error, "cannot read collection");
                self.files.clear();
                self.by_uid.clear();
                return;
            }
        };

        let mut present = HashSet::new();
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            // Temporary files (`.name.ics.tmp`) and parked conflicts
            // (`name.ics.<time>.conflict`) end in something else.
            if path.extension().and_then(|e| e.to_str()) != Some(extension) {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
                continue;
            };
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let stamp = Stamp {
                modified: metadata.modified().ok(),
                len: metadata.len(),
            };
            if self
                .files
                .get(&name)
                .is_some_and(|file| file.stamp == stamp)
            {
                present.insert(name);
                continue;
            }

            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "cannot read item file");
                    continue;
                }
            };
            let revision = revision(&bytes);
            if let Some(file) = self.files.get_mut(&name)
                && file.revision == revision
            {
                file.stamp = stamp;
                present.insert(name);
                continue;
            }
            // cosmic-pim reads with `read_to_string` and skips what isn't
            // UTF-8; so does this, or the two would disagree on what is there.
            let Ok(text) = std::str::from_utf8(&bytes) else {
                tracing::warn!(path = %path.display(), "item file is not UTF-8; skipped");
                continue;
            };
            let (events, todos, contacts) = File::parse(kind, &self.meta.id, &name, text);
            self.files.insert(
                name.clone(),
                File {
                    stamp,
                    revision,
                    events,
                    todos,
                    contacts,
                },
            );
            present.insert(name);
        }
        self.files.retain(|name, _| present.contains(name));
        self.index_uids();
    }

    fn index_uids(&mut self) {
        let mut names: Vec<&String> = self.files.keys().collect();
        names.sort();
        self.by_uid.clear();
        for name in names {
            for item in self.files[name].items() {
                self.by_uid.entry(item.uid).or_insert_with(|| name.clone());
            }
        }
    }
}

/// Rescans the collections of one kind against what the directory listing
/// found, pushing item changes to `out`. Returns whether the collections
/// themselves changed.
fn rescan_kind(
    kind: CollectionKind,
    found: &[CalendarMeta],
    map: &mut BTreeMap<String, Collection>,
    out: &mut Vec<ItemChanges>,
) -> bool {
    let mut collections_changed = false;
    let mut seen = HashSet::new();

    for meta in found {
        seen.insert(meta.id.clone());
        let collection = map.entry(meta.id.clone()).or_insert_with(|| {
            collections_changed = true;
            Collection {
                meta: meta.clone(),
                files: HashMap::new(),
                by_uid: HashMap::new(),
            }
        });
        let old = &collection.meta;
        if old.name != meta.name
            || old.color != meta.color
            || old.read_only != meta.read_only
            || old.path != meta.path
        {
            collections_changed = true;
        }
        collection.meta = meta.clone();

        let before = collection.revisions();
        collection.rescan(kind);
        let after = collection.revisions();
        out.extend(diff(kind, &meta.id, &before, &after));
    }

    let gone: Vec<String> = map
        .keys()
        .filter(|id| !seen.contains(*id))
        .cloned()
        .collect();
    for id in gone {
        collections_changed = true;
        if let Some(collection) = map.remove(&id) {
            out.extend(diff(kind, &id, &collection.revisions(), &BTreeMap::new()));
        }
    }
    collections_changed
}

fn diff(
    kind: CollectionKind,
    collection: &str,
    before: &BTreeMap<ItemRef, String>,
    after: &BTreeMap<ItemRef, String>,
) -> Option<ItemChanges> {
    let mut changes = ItemChanges {
        kind,
        collection: collection.to_owned(),
        added: Vec::new(),
        modified: Vec::new(),
        removed: Vec::new(),
    };
    for (item, revision) in after {
        match before.get(item) {
            None => changes.added.push(item.clone()),
            Some(old) if old != revision => changes.modified.push(item.clone()),
            Some(_) => {}
        }
    }
    changes.removed = before
        .keys()
        .filter(|item| !after.contains_key(*item))
        .cloned()
        .collect();

    let nothing =
        changes.added.is_empty() && changes.modified.is_empty() && changes.removed.is_empty();
    (!nothing).then_some(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENT: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:ev-1\r\nDTSTAMP:20261001T000000Z\r\nDTSTART:20261005T090000Z\r\nDTEND:20261005T100000Z\r\nSUMMARY:Standup\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    const TODO: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VTODO\r\nUID:todo-1\r\nDTSTAMP:20261001T000000Z\r\nSUMMARY:Water the plants\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    const CARD: &str = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:card-1\r\nFN:Ada Lovelace\r\nEMAIL:ada@example.com\r\nEND:VCARD\r\n";

    struct Roots {
        _dir: tempfile::TempDir,
        calendars: PathBuf,
        books: PathBuf,
    }

    fn roots() -> Roots {
        let dir = tempfile::tempdir().unwrap();
        let calendars = dir.path().join("calendars");
        let books = dir.path().join("contacts");
        std::fs::create_dir_all(calendars.join("personal")).unwrap();
        std::fs::create_dir_all(books.join("personal")).unwrap();
        Roots {
            _dir: dir,
            calendars,
            books,
        }
    }

    fn item(kind: ItemKind, uid: &str) -> ItemRef {
        ItemRef {
            kind,
            uid: uid.to_owned(),
        }
    }

    #[test]
    fn finds_events_tasks_and_contacts_in_same_named_collections() {
        let roots = roots();
        std::fs::write(roots.calendars.join("personal/ev-1.ics"), EVENT).unwrap();
        std::fs::write(roots.calendars.join("personal/todo-1.ics"), TODO).unwrap();
        std::fs::write(roots.books.join("personal/card-1.vcf"), CARD).unwrap();

        let catalog = Catalog::new(&roots.calendars, &roots.books);

        assert!(catalog.contains(CollectionKind::Calendar, "personal"));
        assert!(catalog.contains(CollectionKind::AddressBook, "personal"));
        let todos: Vec<&str> = catalog.todos(&[]).map(|(t, _)| t.uid.as_str()).collect();
        assert_eq!(todos, ["todo-1"]);
        let cards: Vec<&Contact> = catalog
            .contacts(&[])
            .map(|(card, _)| &card.contact)
            .collect();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].label(), "Ada Lovelace");
        assert!(cards[0].raw.is_empty());
        let event = catalog
            .locate(CollectionKind::Calendar, "personal", "ev-1")
            .unwrap();
        assert_eq!(event.path, roots.calendars.join("personal/ev-1.ics"));
        assert_eq!(event.file_name, "ev-1.ics");
        assert_eq!(event.revision, revision(EVENT.as_bytes()));
        assert_eq!(
            catalog.revision_of(CollectionKind::Calendar, "personal", "ev-1"),
            Some(event.revision.as_str())
        );
        assert_eq!(
            catalog.locate(CollectionKind::Calendar, "personal", "card-1"),
            Err(Lookup::NoItem)
        );
        assert_eq!(
            catalog.locate(CollectionKind::Calendar, "work", "ev-1"),
            Err(Lookup::NoCollection)
        );
    }

    #[test]
    fn a_rescan_reports_what_changed_and_nothing_else() {
        let roots = roots();
        std::fs::write(roots.calendars.join("personal/ev-1.ics"), EVENT).unwrap();
        std::fs::write(roots.calendars.join("personal/todo-1.ics"), TODO).unwrap();
        let mut catalog = Catalog::new(&roots.calendars, &roots.books);

        assert!(catalog.rescan().is_empty());

        std::fs::write(
            roots.calendars.join("personal/ev-1.ics"),
            EVENT.replace("Standup", "Standup, moved"),
        )
        .unwrap();
        std::fs::remove_file(roots.calendars.join("personal/todo-1.ics")).unwrap();
        std::fs::write(roots.books.join("personal/card-1.vcf"), CARD).unwrap();

        let changes = catalog.rescan();
        assert!(!changes.collections);
        assert_eq!(
            changes.items,
            [
                ItemChanges {
                    kind: CollectionKind::Calendar,
                    collection: "personal".into(),
                    added: vec![],
                    modified: vec![item(ItemKind::Event, "ev-1")],
                    removed: vec![item(ItemKind::Todo, "todo-1")],
                },
                ItemChanges {
                    kind: CollectionKind::AddressBook,
                    collection: "personal".into(),
                    added: vec![item(ItemKind::Contact, "card-1")],
                    modified: vec![],
                    removed: vec![],
                },
            ]
        );
    }

    #[test]
    fn rewriting_the_same_bytes_is_no_change() {
        let roots = roots();
        let path = roots.calendars.join("personal/ev-1.ics");
        std::fs::write(&path, EVENT).unwrap();
        let mut catalog = Catalog::new(&roots.calendars, &roots.books);

        std::fs::write(&path, EVENT).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();

        assert!(catalog.rescan().is_empty());
    }

    #[test]
    fn collections_coming_going_and_renamed_are_announced() {
        let roots = roots();
        std::fs::write(roots.calendars.join("personal/ev-1.ics"), EVENT).unwrap();
        let mut catalog = Catalog::new(&roots.calendars, &roots.books);

        std::fs::write(roots.calendars.join("personal/displayname"), "Private").unwrap();
        let changes = catalog.rescan();
        assert!(changes.collections);
        assert!(changes.items.is_empty());

        std::fs::remove_dir_all(roots.calendars.join("personal")).unwrap();
        let changes = catalog.rescan();
        assert!(changes.collections);
        assert_eq!(
            changes.items,
            [ItemChanges {
                kind: CollectionKind::Calendar,
                collection: "personal".into(),
                added: vec![],
                modified: vec![],
                removed: vec![item(ItemKind::Event, "ev-1")],
            }]
        );
        assert!(!catalog.contains(CollectionKind::Calendar, "personal"));
    }

    #[test]
    fn an_event_and_its_overrides_are_one_item() {
        let roots = roots();
        let series = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:series\r\nDTSTAMP:20261001T000000Z\r\nDTSTART:20261005T090000Z\r\nDTEND:20261005T100000Z\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nSUMMARY:Weekly\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:series\r\nDTSTAMP:20261001T000000Z\r\nRECURRENCE-ID:20261012T090000Z\r\nDTSTART:20261012T110000Z\r\nDTEND:20261012T120000Z\r\nSUMMARY:Weekly, later\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        std::fs::write(roots.calendars.join("personal/series.ics"), series).unwrap();
        let mut catalog = Catalog::new(&roots.calendars, &roots.books);
        std::fs::remove_file(roots.calendars.join("personal/series.ics")).unwrap();

        let changes = catalog.rescan();
        assert_eq!(changes.items[0].removed, [item(ItemKind::Event, "series")]);
    }
}
