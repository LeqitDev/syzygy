// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Events, tasks and contacts as this crate hands them out: syzygy's own
//! types, so an app is not tied to the version of cosmic-pim underneath.
//!
//! Each type carries what an app shows and edits. What it doesn't carry stays
//! in the file: an edit changes the lines of the fields that changed and
//! leaves every other byte as it was.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
pub use chrono_tz::Tz;

pub use crate::TodoStatus;

/// A start, end or due time as an item stores it.
///
/// Unlike [`crate::When`], which listings give with the offset of the zone
/// syzygyd reads dates in, this keeps the timezone the item was written in,
/// so an event set in Athens stays in Athens when a user in Berlin edits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Time {
    /// A whole day.
    Date(NaiveDate),
    /// A wall-clock time that means the same wherever the viewer is.
    Floating(NaiveDateTime),
    /// A wall-clock time in a timezone. `Tz::UTC` for a time written in UTC.
    Zoned(NaiveDateTime, Tz),
}

impl Time {
    /// Whether this is a whole day.
    #[must_use]
    pub fn is_all_day(self) -> bool {
        matches!(self, Self::Date(_))
    }

    /// The moment this is, reading dates and floating times in `local`, the
    /// zone the viewer is in ([`crate::Client::local_timezone`]).
    #[must_use]
    pub fn to_utc(self, local: Tz) -> DateTime<Utc> {
        crate::model::convert::time_to(self).to_utc(local)
    }

    /// The wall-clock time this is in `local`.
    #[must_use]
    pub fn local(self, local: Tz) -> NaiveDateTime {
        crate::model::convert::time_to(self).naive_local(local)
    }

    /// The date this falls on in `local`.
    #[must_use]
    pub fn date(self, local: Tz) -> NaiveDate {
        self.local(local).date()
    }
}

/// An event: a one-off, a whole series, or one instance of a series.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Event {
    /// The title.
    pub summary: String,
    /// Notes.
    pub description: Option<String>,
    /// Where.
    pub location: Option<String>,
    /// When it starts.
    pub start: Time,
    /// When it ends, exclusive: an all-day event on 1 October ends on 2
    /// October.
    pub end: Time,
    /// Whether and how it repeats. For one instance of a series, the
    /// series' rule, which only an edit of the whole series can change.
    pub repeat: Repeat,
    /// When to remind, as offsets from the start: negative is before.
    /// Alarms set another way, from the end or at a fixed time, are kept as
    /// they are.
    pub alarms: Vec<Duration>,
    /// Who is invited, in the file's order.
    pub attendees: Vec<Attendee>,
    /// Who called the meeting.
    pub organizer: Option<Attendee>,
    /// Whether it is confirmed, tentative or cancelled, when the file says.
    pub status: Option<EventStatus>,
    /// Whether it makes its time busy, as free/busy lookups see it. An event
    /// that leaves the time free, such as a reminder to call someone, is not.
    pub busy: bool,
    /// Who may see its details, when the file says.
    pub privacy: Option<Privacy>,
    /// Categories, in the file's order.
    pub categories: Vec<String>,
    /// A link about it.
    pub url: Option<String>,
    /// Its own colour, a CSS colour name such as `turquoise`, over its
    /// calendar's.
    pub color: Option<String>,
    /// Where to join it: a video call, a phone bridge, a chat room.
    pub conferences: Vec<Conference>,
}

impl Event {
    /// A new event with nothing but a title and its times.
    #[must_use]
    pub fn new(summary: impl Into<String>, start: Time, end: Time) -> Self {
        Self {
            summary: summary.into(),
            description: None,
            location: None,
            start,
            end,
            repeat: Repeat::Never,
            alarms: Vec::new(),
            attendees: Vec::new(),
            organizer: None,
            status: None,
            busy: true,
            privacy: None,
            categories: Vec::new(),
            url: None,
            color: None,
            conferences: Vec::new(),
        }
    }
}

/// Whether an event takes place, RFC 5545's `STATUS`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum EventStatus {
    /// It may.
    Tentative,
    /// It does.
    Confirmed,
    /// It doesn't.
    Cancelled,
    /// Another value, as the file spells it.
    Other(String),
}

/// Who may see an event's details, RFC 5545's `CLASS`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Privacy {
    /// Anyone who can see the calendar.
    Public,
    /// Only its owner; others see the time as busy.
    Private,
    /// Others see that it exists and when, not what it is.
    Confidential,
    /// Another value, as the file spells it.
    Other(String),
}

/// Somewhere to join an event, RFC 7986's `CONFERENCE`, or the Meet link
/// Google writes as `X-GOOGLE-CONFERENCE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conference {
    /// Its address: `https://meet.jit.si/…`, `tel:+1-555-0100`.
    pub uri: String,
    /// What to call it, such as "Join the call".
    pub label: Option<String>,
    /// What it offers, lowercased: `audio`, `video`, `chat`, `phone`,
    /// `screen`, `moderator`, `feed`.
    pub features: Vec<String>,
    pub(crate) source: Option<syzygy_format::event::ConferenceSource>,
}

impl Conference {
    /// A new place to join, with no label or features.
    #[must_use]
    pub fn new(uri: impl Into<String>) -> Self {
        Self {
            uri: uri.into(),
            label: None,
            features: Vec::new(),
            source: None,
        }
    }

    /// The same, with this label.
    #[must_use]
    pub fn with_label(self, label: impl Into<String>) -> Self {
        Self {
            label: Some(label.into()),
            ..self
        }
    }

    /// A video call at `uri`, which offers audio and video.
    #[must_use]
    pub fn video(uri: impl Into<String>) -> Self {
        Self {
            features: vec!["audio".to_owned(), "video".to_owned()],
            ..Self::new(uri)
        }
    }
}

/// Whether and how an event or task repeats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Repeat {
    /// It doesn't.
    Never,
    /// Every day, week, month or year, or every so many.
    Every(Recurrence),
    /// A rule the simple form can't express, such as "the second Tuesday",
    /// as the file writes it (an RFC 5545 `RRULE` value). Left as it is, it
    /// is kept byte for byte.
    Other(String),
}

/// A simple repeat rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recurrence {
    /// How often.
    pub freq: Freq,
    /// Every how many: 2 with `Freq::Weekly` is every other week.
    pub interval: u16,
    /// When it stops.
    pub until: Until,
}

impl Recurrence {
    /// Every day, week, month or year, forever.
    #[must_use]
    pub fn new(freq: Freq) -> Self {
        Self {
            freq,
            interval: 1,
            until: Until::Forever,
        }
    }
}

/// How often a [`Recurrence`] repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Freq {
    /// Daily.
    Daily,
    /// Weekly, on the start's weekday.
    Weekly,
    /// Monthly, on the start's day of the month.
    Monthly,
    /// Yearly, on the start's date.
    Yearly,
}

/// When a [`Recurrence`] stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Until {
    /// It doesn't.
    Forever,
    /// After this many occurrences, the first included.
    Count(u32),
    /// With the last occurrence on this day, in the series' own zone.
    Date(NaiveDate),
}

/// Someone invited to an event, or its organizer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attendee {
    /// Their address, lowercased, without `mailto:`.
    pub email: String,
    /// Their name, when the file gives one.
    pub name: Option<String>,
    /// Whether they are coming.
    pub status: Option<Participation>,
    /// The line this was read from and what it said, so an attendee left as
    /// it was is written back with every parameter it had.
    pub(crate) source: Option<AttendeeSource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AttendeeSource {
    pub line: String,
    pub email: String,
    pub name: Option<String>,
    pub status: Option<Participation>,
}

impl Attendee {
    /// Someone new to invite.
    #[must_use]
    pub fn new(email: impl Into<String>, name: Option<String>) -> Self {
        Self {
            email: email.into(),
            name,
            status: None,
            source: None,
        }
    }
}

/// An attendee's answer, RFC 5545's `PARTSTAT`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Participation {
    /// Not answered yet.
    NeedsAction,
    /// Coming.
    Accepted,
    /// Not coming.
    Declined,
    /// Maybe.
    Tentative,
    /// Passed on to someone else.
    Delegated,
    /// Another value, as the file spells it.
    Other(String),
}

/// A task.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Todo {
    /// The title.
    pub summary: String,
    /// Notes.
    pub description: Option<String>,
    /// Where it stands.
    pub status: TodoStatus,
    /// When work may begin.
    pub start: Option<Time>,
    /// When it is due.
    pub due: Option<Time>,
    /// When it was completed.
    pub completed: Option<DateTime<Utc>>,
    /// 1 is highest and 9 lowest.
    pub priority: Option<u8>,
    /// 0 to 100.
    pub percent_complete: u8,
    /// The UID of the task this one is a subtask of.
    pub parent: Option<String>,
    /// Categories.
    pub categories: Vec<String>,
    /// Whether and how it repeats.
    pub repeat: Repeat,
    /// When to remind, as the file's plain `TRIGGER` offsets: negative is
    /// before. Alarms set another way are kept as they are.
    pub alarms: Vec<Duration>,
}

impl Todo {
    /// A new, undated task.
    #[must_use]
    pub fn new(summary: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            description: None,
            status: TodoStatus::NeedsAction,
            start: None,
            due: None,
            completed: None,
            priority: None,
            percent_complete: 0,
            parent: None,
            categories: Vec::new(),
            repeat: Repeat::Never,
            alarms: Vec::new(),
        }
    }

    /// Whether it is finished: completed or cancelled.
    #[must_use]
    pub fn is_done(&self) -> bool {
        matches!(self.status, TodoStatus::Completed | TodoStatus::Cancelled)
    }

    /// Marks it done, or reopens it. Status, completion time and percentage
    /// change together, since apps disagree about which one they read.
    pub fn set_done(&mut self, done: bool) {
        if done {
            self.status = TodoStatus::Completed;
            self.percent_complete = 100;
            self.completed = Some(Utc::now());
        } else {
            self.status = TodoStatus::NeedsAction;
            self.percent_complete = 0;
            self.completed = None;
        }
    }
}

/// A person or organisation in an address book.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Contact {
    /// The name to show: the formatted name, or the best stand-in the card
    /// has.
    pub display_name: String,
    /// The name, in its parts.
    pub name: Name,
    /// Nicknames.
    pub nicknames: Vec<String>,
    /// Email addresses.
    pub emails: Vec<Labeled>,
    /// Phone numbers, as written.
    pub phones: Vec<Labeled>,
    /// Web addresses.
    pub urls: Vec<Labeled>,
    /// Postal addresses.
    pub addresses: Vec<Address>,
    /// The organisation.
    pub organisation: Option<String>,
    /// Units within the organisation, outermost first.
    pub departments: Vec<String>,
    /// Job title.
    pub title: Option<String>,
    /// Notes.
    pub note: Option<String>,
    /// Birthday.
    pub birthday: Option<Birthday>,
    /// Wedding or other anniversary.
    pub anniversary: Option<Birthday>,
    /// Categories.
    pub categories: Vec<String>,
    /// Social profiles: Instagram, Mastodon, LinkedIn and so on.
    pub socials: Vec<Profile>,
    /// Chat accounts: Matrix, XMPP, Signal and so on.
    pub chats: Vec<Profile>,
}

impl Contact {
    /// A new contact with nothing but a name to show.
    #[must_use]
    pub fn new(display_name: impl Into<String>) -> Self {
        Self {
            display_name: display_name.into(),
            ..Self::default()
        }
    }
}

/// A name in its parts, vCard's `N`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Name {
    /// Given name.
    pub given: String,
    /// Family name.
    pub family: String,
    /// Middle names.
    pub additional: String,
    /// Such as "Dr.".
    pub prefix: String,
    /// Such as "Jr.".
    pub suffix: String,
}

/// An email address, phone number or web address, with its labels.
///
/// An entry read from a card keeps the parameters its line had. One from a
/// labelled group (Apple's `item1.EMAIL` with an `item1.X-ABLabel`) is
/// changed in place, label and all; removing it from the list leaves it on
/// the card, as cosmic-pim does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Labeled {
    /// The address or number.
    pub value: String,
    /// vCard `TYPE`s, lowercased: `home`, `work`, `cell` and so on.
    pub kinds: Vec<String>,
    /// Whether it is a preferred one.
    pub preferred: bool,
    pub(crate) source: Option<LabeledSource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LabeledSource {
    pub pref: Option<u8>,
    pub group: Option<String>,
    pub params: Vec<String>,
}

impl Labeled {
    /// A new entry with no labels.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            kinds: Vec::new(),
            preferred: false,
            source: None,
        }
    }

    /// A new entry with labels, such as `["work"]`.
    #[must_use]
    pub fn with_kinds(value: impl Into<String>, kinds: &[&str]) -> Self {
        Self {
            kinds: kinds.iter().map(|&kind| kind.to_owned()).collect(),
            ..Self::new(value)
        }
    }
}

/// An account someone has somewhere: a social profile (vCard
/// `SOCIALPROFILE`, RFC 9554) or a chat account (`IMPP`).
///
/// It needs a link, or a username and the service it is on. Entries read
/// from a card keep its spelling, Apple's included; one labelled in a group
/// (Apple's `item1.IMPP` with an `item1.X-ABLabel`) is changed in place when
/// only its address changes. Read back, entries are in the card's order,
/// with a new one after those written the same way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// The service, as the card names it: `Instagram`, `Mastodon`, `Matrix`.
    pub service: Option<String>,
    /// The username on it.
    pub username: Option<String>,
    /// The link to the profile, or for a chat account its address, such as
    /// `xmpp:ada@example.org` or `matrix:u/ada:example.org`.
    pub uri: Option<String>,
    pub(crate) source: Option<syzygy_format::card::Source>,
}

impl Profile {
    /// A username on a service, with no link.
    #[must_use]
    pub fn social(service: impl Into<String>, username: impl Into<String>) -> Self {
        Self {
            service: Some(service.into()),
            username: Some(username.into()),
            ..Self::default()
        }
    }

    /// A chat account on a service, at its address.
    #[must_use]
    pub fn chat(service: impl Into<String>, uri: impl Into<String>) -> Self {
        Self {
            service: Some(service.into()),
            uri: Some(uri.into()),
            ..Self::default()
        }
    }

    /// The same, with this link to the profile or address of the account.
    #[must_use]
    pub fn with_link(self, uri: impl Into<String>) -> Self {
        Self {
            uri: Some(uri.into()),
            ..self
        }
    }

    /// The same, with this username.
    #[must_use]
    pub fn with_username(self, username: impl Into<String>) -> Self {
        Self {
            username: Some(username.into()),
            ..self
        }
    }

    /// Where the profile is: its link, or for a well-known service one made
    /// from the username. Discord isn't one: its links need the account's
    /// number, not its name.
    #[must_use]
    pub fn link(&self) -> Option<String> {
        if let Some(uri) = &self.uri {
            return Some(uri.clone());
        }
        let username = self.username.as_deref()?.trim().trim_start_matches('@');
        let safe = |name: &str| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
        };
        let service = self.service.as_deref()?.trim().to_lowercase();
        if service == "mastodon" {
            let (user, host) = username.split_once('@')?;
            return (safe(user) && safe(host)).then(|| format!("https://{host}/@{user}"));
        }
        if !safe(username) {
            return None;
        }
        let base = match service.as_str() {
            "instagram" => "https://www.instagram.com/",
            "x" | "twitter" => "https://x.com/",
            "github" => "https://github.com/",
            "linkedin" => "https://www.linkedin.com/in/",
            "bluesky" | "bsky" => "https://bsky.app/profile/",
            "threads" => "https://www.threads.com/@",
            "tiktok" => "https://www.tiktok.com/@",
            "youtube" => "https://www.youtube.com/@",
            "reddit" => "https://www.reddit.com/user/",
            "twitch" => "https://www.twitch.tv/",
            "facebook" => "https://www.facebook.com/",
            _ => return None,
        };
        Some(format!("{base}{username}"))
    }
}

/// A postal address, vCard's `ADR`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Address {
    /// Post office box.
    pub po_box: String,
    /// Apartment or suite.
    pub extended: String,
    /// Street and number.
    pub street: String,
    /// City.
    pub locality: String,
    /// State or province.
    pub region: String,
    /// Postal code.
    pub postal_code: String,
    /// Country.
    pub country: String,
    /// vCard `TYPE`s, lowercased: `home`, `work`.
    pub kinds: Vec<String>,
    pub(crate) source: Option<AddressSource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AddressSource {
    pub group: Option<String>,
    pub params: Vec<String>,
}

/// A birthday or an anniversary, with or without the year.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Birthday {
    /// A full date.
    Date(NaiveDate),
    /// A month and day, for someone who doesn't give the year.
    MonthDay {
        /// 1 to 12.
        month: u32,
        /// 1 to 31.
        day: u32,
    },
}

/// A contact group: a named list of contacts in the same address book.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Group {
    /// The name to show.
    pub name: String,
    /// The UIDs of its members. Members named some other way, such as by
    /// email address, aren't listed and are kept.
    pub members: Vec<String>,
}

impl Group {
    /// A new, empty group.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            members: Vec::new(),
        }
    }
}

/// A contact's photo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Photo {
    /// The image itself.
    Bytes {
        /// The image data.
        data: Vec<u8>,
        /// Its MIME type, when the card names one.
        mime: Option<String>,
    },
    /// Where the image is. Not fetched: whether to touch the network for an
    /// avatar is the app's decision.
    Uri(String),
}

/// Which occurrences of a series an edit or removal is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// This occurrence alone.
    This,
    /// This occurrence and all that follow.
    ThisAndFollowing,
    /// Every occurrence: the whole series.
    All,
}
