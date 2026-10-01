// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The vCard and iCalendar properties syzygy reads and writes beyond
//! cosmic-pim's model: a contact's social profiles, chat accounts and
//! anniversary, and an event's status, busy time, privacy, categories, link,
//! colour and conferences.
//!
//! cosmic-pim keeps these lines byte for byte but doesn't read them. This
//! crate reads them from the item text and writes them with cosmic-pim's
//! line patcher, which changes the lines named and leaves every other byte as
//! it was. Each property is read in the spellings other apps write and is
//! written back in the one it had. A new property is written as its
//! standard spells it, or as Apple does on a vCard 3.0 card.
//!
//! syzygyd reads cards with it to search and to list anniversaries, and
//! syzygy-client reads and edits both kinds of item with it.

pub mod card;
pub mod event;
mod line;

pub use card::{CardExtras, PatchError, Profile, patch_card, read_card, read_cards};
pub use event::{Conference, EventExtras, patch_event, read_event, vevent_index};
pub use line::Day;
