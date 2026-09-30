// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Items parsed into cosmic-pim's model types, with the `model` feature.

use cosmic_pim_core::model::{Contact, Event, Todo};

use crate::Item;

/// Parsing an [`Item`] with cosmic-pim's own readers. A file may hold more
/// than the item asked for, so each method picks out one UID.
pub trait ItemModel {
    /// The VEVENTs with this UID: the event, then its overrides.
    fn events(&self, calendar: &str, uid: &str) -> Vec<Event>;
    /// The VTODO with this UID.
    fn todo(&self, calendar: &str, uid: &str) -> Option<Todo>;
    /// The vCard with this UID.
    fn contact(&self, book: &str, uid: &str) -> Option<Contact>;
}

impl ItemModel for Item {
    fn events(&self, calendar: &str, uid: &str) -> Vec<Event> {
        cosmic_pim_core::ical::parse_ics(&self.text, calendar, "")
            .into_iter()
            .filter(|event| event.uid == uid)
            .collect()
    }

    fn todo(&self, calendar: &str, uid: &str) -> Option<Todo> {
        cosmic_pim_core::ical::parse_todos(&self.text, calendar, "")
            .into_iter()
            .find(|todo| todo.uid == uid)
    }

    fn contact(&self, book: &str, uid: &str) -> Option<Contact> {
        cosmic_pim_core::vcard::parse_vcards(&self.text, book, "")
            .into_iter()
            .find(|contact| contact.uid == uid)
    }
}
