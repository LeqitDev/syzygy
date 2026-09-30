// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Items read and edited through cosmic-pim's model types, with the `model`
//! feature.
//!
//! Editing goes through cosmic-pim's own patchers, which change the lines
//! the model covers and leave every other byte of the file as it was, so a
//! round trip through the model loses nothing it does not know about. Hand
//! the result to `Client::put_calendar_item` or `Client::put_contact_item`
//! with the item's revision.

use cosmic_pim_core::model::{Contact, Event, Todo};

use crate::Item;

/// Parsing and editing an [`Item`] with cosmic-pim's own readers and
/// writers. A file may hold more than the item asked for, so each method
/// picks out one UID and leaves the rest alone.
pub trait ItemModel {
    /// The VEVENTs with this UID: the event, then its overrides.
    fn events(&self, calendar: &str, uid: &str) -> Vec<Event>;
    /// The VTODO with this UID.
    fn todo(&self, calendar: &str, uid: &str) -> Option<Todo>;
    /// The vCard with this UID.
    fn contact(&self, book: &str, uid: &str) -> Option<Contact>;

    /// The file's text with `event` saved over the VEVENT it names (by UID
    /// and recurrence id), or added if there is none.
    fn with_event(&self, event: &Event) -> String;
    /// The file's text with `todo` saved over the VTODO it names, or added.
    fn with_todo(&self, todo: &Todo) -> String;
    /// The file's text with `contact` saved over the card it names, or
    /// `None` if the file has no card with its UID.
    fn with_contact(&self, contact: &Contact) -> Option<String>;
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

    fn with_event(&self, event: &Event) -> String {
        cosmic_pim_core::ical::upsert_vevent(&self.text, event)
    }

    fn with_todo(&self, todo: &Todo) -> String {
        cosmic_pim_core::ical::upsert_vtodo(&self.text, todo)
    }

    fn with_contact(&self, contact: &Contact) -> Option<String> {
        cosmic_pim_core::vcard::patch_vcard(&self.text, contact)
    }
}

/// The text of a new file holding just `event`, for
/// `Client::put_calendar_item` with no revision.
#[must_use]
pub fn new_event(event: &Event) -> String {
    cosmic_pim_core::ical::to_ics(event)
}

/// The text of a new file holding just `todo`.
#[must_use]
pub fn new_todo(todo: &Todo) -> String {
    cosmic_pim_core::ical::todo_to_ics(todo)
}

/// The text of a new file holding just `contact`.
#[must_use]
pub fn new_contact(contact: &Contact) -> String {
    cosmic_pim_core::vcard::to_vcard(contact)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENT: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Weird//EN\r\nBEGIN:VEVENT\r\nUID:e\r\nDTSTAMP:20261001T000000Z\r\nDTSTART:20261005T090000Z\r\nDTEND:20261005T100000Z\r\nSUMMARY:Before\r\nSTATUS:TENTATIVE\r\nX-VENDOR;X-P=1:keep me\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn an_edit_through_the_model_keeps_what_the_model_does_not_know() {
        let item = Item {
            text: EVENT.to_owned(),
            revision: String::new(),
        };
        let mut event = item.events("personal", "e").remove(0);
        event.summary = "After".into();
        let text = item.with_event(&event);

        assert!(text.contains("SUMMARY:After\r\n"), "{text}");
        assert!(!text.contains("SUMMARY:Before"));
        for kept in [
            "PRODID:-//Weird//EN\r\n",
            "STATUS:TENTATIVE\r\n",
            "X-VENDOR;X-P=1:keep me\r\n",
        ] {
            assert!(text.contains(kept), "lost {kept:?} in {text}");
        }
    }
}
