// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Between syzygy's own types and cosmic-pim's.
//!
//! Reading makes an own value from a cosmic-pim one. Writing never builds a
//! cosmic-pim value from an own one: it applies the fields that differ
//! between what was read (`before`) and what the app made of it (`after`)
//! onto the cosmic-pim value read from the file. So what the own types don't
//! carry stays, a field the app didn't touch is left as the file has it now,
//! and cosmic-pim's patchers rewrite only the lines of the fields that
//! changed.

use chrono::{DateTime, NaiveDateTime};
use cosmic_pim_core::model as pim;

use syzygy_format::{CardExtras, Day, EventExtras};

use super::types::{
    Address, AddressSource, Attendee, AttendeeSource, Birthday, Conference, Contact, Event,
    EventStatus, Freq, Labeled, LabeledSource, Name, Participation, Privacy, Profile, Recurrence,
    Repeat, Time, Todo, TodoStatus, Until,
};

pub(crate) fn time_from(time: pim::EventTime) -> Time {
    match time {
        pim::EventTime::Date(date) => Time::Date(date),
        pim::EventTime::Floating(time) => Time::Floating(time),
        pim::EventTime::Zoned(time, zone) => Time::Zoned(time, zone),
    }
}

pub(crate) fn time_to(time: Time) -> pim::EventTime {
    match time {
        Time::Date(date) => pim::EventTime::Date(date),
        Time::Floating(time) => pim::EventTime::Floating(time),
        Time::Zoned(time, zone) => pim::EventTime::Zoned(time, zone),
    }
}

/// A time as a wall-clock value in its own zone: the frame a series moves
/// in, and the one EXDATE and RECURRENCE-ID values are written in.
pub(crate) fn own_frame(time: pim::EventTime) -> NaiveDateTime {
    match time {
        pim::EventTime::Date(date) => date.and_time(chrono::NaiveTime::MIN),
        pim::EventTime::Floating(time) | pim::EventTime::Zoned(time, _) => time,
    }
}

fn repeat_from(rule: Option<&str>, start: pim::EventTime) -> Repeat {
    let Some(rule) = rule else {
        return Repeat::Never;
    };
    let simple = pim::Recurrence::parse(rule, start).and_then(|recurrence| {
        let freq = match recurrence.freq {
            pim::Freq::Never => return None,
            pim::Freq::Daily => Freq::Daily,
            pim::Freq::Weekly => Freq::Weekly,
            pim::Freq::Monthly => Freq::Monthly,
            pim::Freq::Yearly => Freq::Yearly,
        };
        let until = match recurrence.end {
            pim::RepeatEnd::Never => Until::Forever,
            pim::RepeatEnd::After(count) => Until::Count(count),
            pim::RepeatEnd::On(date) => Until::Date(date),
        };
        Some(Recurrence {
            freq,
            interval: recurrence.interval,
            until,
        })
    });
    match simple {
        Some(recurrence) => Repeat::Every(recurrence),
        None => Repeat::Other(rule.to_owned()),
    }
}

/// The RRULE for `repeat` on a series starting at `start`, over the rule
/// `original` it had, whose unchanged parts keep their spelling.
fn rrule_to(repeat: &Repeat, start: pim::EventTime, original: Option<&str>) -> Option<String> {
    match repeat {
        Repeat::Never => None,
        Repeat::Other(rule) => Some(rule.clone()),
        Repeat::Every(recurrence) => {
            let recurrence = pim::Recurrence {
                freq: match recurrence.freq {
                    Freq::Daily => pim::Freq::Daily,
                    Freq::Weekly => pim::Freq::Weekly,
                    Freq::Monthly => pim::Freq::Monthly,
                    Freq::Yearly => pim::Freq::Yearly,
                },
                interval: recurrence.interval.max(1),
                end: match recurrence.until {
                    Until::Forever => pim::RepeatEnd::Never,
                    Until::Count(count) => pim::RepeatEnd::After(count),
                    Until::Date(date) => pim::RepeatEnd::On(date),
                },
            };
            match original {
                Some(original) => recurrence.to_rrule_keeping(start, original),
                None => recurrence.to_rrule(start),
            }
        }
    }
}

fn participation_from(partstat: &str) -> Participation {
    match partstat.trim().to_ascii_uppercase().as_str() {
        "NEEDS-ACTION" => Participation::NeedsAction,
        "ACCEPTED" => Participation::Accepted,
        "DECLINED" => Participation::Declined,
        "TENTATIVE" => Participation::Tentative,
        "DELEGATED" => Participation::Delegated,
        _ => Participation::Other(partstat.to_owned()),
    }
}

fn participation_to(status: &Participation) -> String {
    match status {
        Participation::NeedsAction => "NEEDS-ACTION".to_owned(),
        Participation::Accepted => "ACCEPTED".to_owned(),
        Participation::Declined => "DECLINED".to_owned(),
        Participation::Tentative => "TENTATIVE".to_owned(),
        Participation::Delegated => "DELEGATED".to_owned(),
        Participation::Other(other) => other.clone(),
    }
}

fn attendee_from(attendee: &pim::Attendee) -> Attendee {
    let status = attendee.partstat.as_deref().map(participation_from);
    Attendee {
        email: attendee.email.clone(),
        name: attendee.name.clone(),
        status: status.clone(),
        source: attendee.raw.as_ref().map(|line| AttendeeSource {
            line: line.clone(),
            email: attendee.email.clone(),
            name: attendee.name.clone(),
            status,
        }),
    }
}

/// An attendee as it was read goes back as its own line; one whose fields
/// changed, or a new one, is written from its fields.
fn attendee_to(attendee: &Attendee) -> pim::Attendee {
    let raw = attendee
        .source
        .as_ref()
        .filter(|source| {
            source.email == attendee.email
                && source.name == attendee.name
                && source.status == attendee.status
        })
        .map(|source| source.line.clone());
    pim::Attendee {
        email: pim::normalise_address(&attendee.email),
        name: attendee.name.clone(),
        partstat: attendee.status.as_ref().map(participation_to),
        raw,
    }
}

/// `event` as its own type. `repeat` is the series' rule, which an override
/// doesn't carry itself.
pub(crate) fn event_from(event: &pim::Event, repeat: Repeat) -> Event {
    let extras = syzygy_format::read_event(&event.other);
    Event {
        status: extras.status.map(|status| match status.as_str() {
            "TENTATIVE" => EventStatus::Tentative,
            "CONFIRMED" => EventStatus::Confirmed,
            "CANCELLED" => EventStatus::Cancelled,
            _ => EventStatus::Other(status),
        }),
        busy: !extras.transparent,
        privacy: extras.class.map(|class| match class.as_str() {
            "PUBLIC" => Privacy::Public,
            "PRIVATE" => Privacy::Private,
            "CONFIDENTIAL" => Privacy::Confidential,
            _ => Privacy::Other(class),
        }),
        categories: extras.categories,
        url: extras.url,
        color: extras.color,
        conferences: extras
            .conferences
            .into_iter()
            .map(|conference| Conference {
                uri: conference.uri,
                label: conference.label,
                features: conference.features,
                source: conference.source,
            })
            .collect(),
        summary: event.summary.clone(),
        description: event.description.clone(),
        location: event.location.clone(),
        start: time_from(event.start),
        end: time_from(event.end),
        repeat,
        alarms: event.alarms.clone(),
        attendees: event.attendees.iter().map(attendee_from).collect(),
        organizer: event.organizer.as_ref().map(attendee_from),
    }
}

/// A master's or one-off's rule, as its own type.
pub(crate) fn series_repeat(event: &pim::Event) -> Repeat {
    repeat_from(event.rrule.as_deref(), event.start)
}

/// Applies what changed from `before` to `after` onto `target`, times
/// included as they are. Moving a series by a shift is the caller's.
pub(crate) fn apply_event(target: &mut pim::Event, before: &Event, after: &Event) {
    if before.summary != after.summary {
        target.summary.clone_from(&after.summary);
    }
    if before.description != after.description {
        target.description.clone_from(&after.description);
    }
    if before.location != after.location {
        target.location.clone_from(&after.location);
    }
    let kind_changed = before.start.is_all_day() != after.start.is_all_day();
    if before.start != after.start {
        target.start = time_to(after.start);
    }
    if before.end != after.end {
        target.end = time_to(after.end);
    }
    // A rule's UNTIL is written in the start's value type, so an all-day
    // toggle rewrites it even when the rule itself didn't change.
    let simple = matches!(after.repeat, Repeat::Every(_));
    if before.repeat != after.repeat || (kind_changed && simple) {
        target.rrule = rrule_to(&after.repeat, target.start, target.rrule.as_deref());
    }
    if before.alarms != after.alarms {
        target.alarms.clone_from(&after.alarms);
    }
    if before.attendees != after.attendees {
        target.attendees = after.attendees.iter().map(attendee_to).collect();
    }
    if before.organizer != after.organizer {
        target.organizer = after.organizer.as_ref().map(attendee_to);
    }
}

/// What `event` carries beyond cosmic-pim's model, as syzygy-format writes
/// it. Applied by patching the event's component once cosmic-pim has
/// written it, since a patch of an existing event leaves these lines alone.
pub(crate) fn event_extras(event: &Event) -> EventExtras {
    EventExtras {
        status: event.status.as_ref().map(|status| match status {
            EventStatus::Tentative => "TENTATIVE".to_owned(),
            EventStatus::Confirmed => "CONFIRMED".to_owned(),
            EventStatus::Cancelled => "CANCELLED".to_owned(),
            EventStatus::Other(other) => other.to_ascii_uppercase(),
        }),
        transparent: !event.busy,
        class: event.privacy.as_ref().map(|privacy| match privacy {
            Privacy::Public => "PUBLIC".to_owned(),
            Privacy::Private => "PRIVATE".to_owned(),
            Privacy::Confidential => "CONFIDENTIAL".to_owned(),
            Privacy::Other(other) => other.to_ascii_uppercase(),
        }),
        categories: event.categories.clone(),
        url: event.url.clone(),
        color: event.color.clone(),
        conferences: event
            .conferences
            .iter()
            .map(|conference| syzygy_format::Conference {
                uri: conference.uri.clone(),
                label: conference.label.clone(),
                features: conference.features.clone(),
                source: conference.source.clone(),
            })
            .collect(),
    }
}

/// Marks an event as edited here: LAST-MODIFIED now, and SEQUENCE up unless
/// it has an organizer, whose client owns that counter (cosmic-pim's rule).
pub(crate) fn touch_event(event: &mut pim::Event) {
    event.last_modified = Some(chrono::Utc::now());
    if event.organizer.is_none() {
        event.sequence = event.sequence.saturating_add(1);
    }
}

fn status_from(status: pim::TodoStatus) -> TodoStatus {
    match status {
        pim::TodoStatus::NeedsAction => TodoStatus::NeedsAction,
        pim::TodoStatus::InProcess => TodoStatus::InProcess,
        pim::TodoStatus::Completed => TodoStatus::Completed,
        pim::TodoStatus::Cancelled => TodoStatus::Cancelled,
    }
}

fn status_to(status: TodoStatus) -> pim::TodoStatus {
    match status {
        TodoStatus::NeedsAction => pim::TodoStatus::NeedsAction,
        TodoStatus::InProcess => pim::TodoStatus::InProcess,
        TodoStatus::Completed => pim::TodoStatus::Completed,
        TodoStatus::Cancelled => pim::TodoStatus::Cancelled,
    }
}

/// What a task's rule is read against: its start, else its due time. An
/// undated task's rule can still be read, only a UTC UNTIL loses its zone.
fn todo_anchor(todo: &pim::Todo) -> pim::EventTime {
    todo.start
        .or(todo.due)
        .unwrap_or(pim::EventTime::Floating(DateTime::UNIX_EPOCH.naive_utc()))
}

pub(crate) fn todo_from(todo: &pim::Todo) -> Todo {
    Todo {
        summary: todo.summary.clone(),
        description: todo.description.clone(),
        status: status_from(todo.status),
        start: todo.start.map(time_from),
        due: todo.due.map(time_from),
        completed: todo.completed,
        priority: (todo.priority != 0).then_some(todo.priority),
        percent_complete: todo.percent_complete,
        parent: todo.related_to.clone(),
        categories: todo.categories.clone(),
        repeat: repeat_from(todo.rrule.as_deref(), todo_anchor(todo)),
        alarms: todo.alarms.clone(),
    }
}

pub(crate) fn apply_todo(target: &mut pim::Todo, before: &Todo, after: &Todo) {
    if before.summary != after.summary {
        target.summary.clone_from(&after.summary);
    }
    if before.description != after.description {
        target.description.clone_from(&after.description);
    }
    if before.status != after.status {
        target.status = status_to(after.status);
    }
    if before.start != after.start {
        target.start = after.start.map(time_to);
    }
    if before.due != after.due {
        target.due = after.due.map(time_to);
    }
    if before.completed != after.completed {
        target.completed = after.completed;
    }
    if before.priority != after.priority {
        target.priority = after.priority.unwrap_or(0);
    }
    if before.percent_complete != after.percent_complete {
        target.percent_complete = after.percent_complete;
    }
    if before.parent != after.parent {
        target.related_to.clone_from(&after.parent);
    }
    if before.categories != after.categories {
        target.categories.clone_from(&after.categories);
    }
    if before.repeat != after.repeat {
        target.rrule = rrule_to(&after.repeat, todo_anchor(target), target.rrule.as_deref());
    }
    if before.alarms != after.alarms {
        target.alarms.clone_from(&after.alarms);
    }
}

/// Marks a task as edited here, as cosmic-pim's own editor does.
pub(crate) fn touch_todo(todo: &mut pim::Todo) {
    todo.last_modified = Some(chrono::Utc::now());
    todo.sequence = todo.sequence.saturating_add(1);
}

fn labeled_from(typed: &pim::Typed) -> Labeled {
    Labeled {
        value: typed.value.clone(),
        kinds: typed.types.clone(),
        preferred: typed.pref.is_some(),
        source: Some(LabeledSource {
            pref: typed.pref,
            group: typed.group.clone(),
            params: typed.params.clone(),
        }),
    }
}

/// An entry goes back with the line it came from's group and parameters,
/// and its exact preference if it is still preferred.
fn labeled_to(labeled: &Labeled) -> pim::Typed {
    let source = labeled.source.as_ref();
    pim::Typed {
        value: labeled.value.clone(),
        types: labeled.kinds.clone(),
        pref: labeled
            .preferred
            .then(|| source.and_then(|source| source.pref).unwrap_or(1)),
        group: source.and_then(|source| source.group.clone()),
        params: source
            .map(|source| source.params.clone())
            .unwrap_or_default(),
    }
}

fn address_from(address: &pim::Address) -> Address {
    Address {
        po_box: address.po_box.clone(),
        extended: address.extended.clone(),
        street: address.street.clone(),
        locality: address.locality.clone(),
        region: address.region.clone(),
        postal_code: address.postal_code.clone(),
        country: address.country.clone(),
        kinds: address.types.clone(),
        source: Some(AddressSource {
            group: address.group.clone(),
            params: address.params.clone(),
        }),
    }
}

fn address_to(address: &Address) -> pim::Address {
    let source = address.source.as_ref();
    pim::Address {
        po_box: address.po_box.clone(),
        extended: address.extended.clone(),
        street: address.street.clone(),
        locality: address.locality.clone(),
        region: address.region.clone(),
        postal_code: address.postal_code.clone(),
        country: address.country.clone(),
        types: address.kinds.clone(),
        params: source
            .map(|source| source.params.clone())
            .unwrap_or_default(),
        group: source.and_then(|source| source.group.clone()),
    }
}

fn profile_from(profile: &syzygy_format::Profile) -> Profile {
    Profile {
        service: profile.service.clone(),
        username: profile.username.clone(),
        uri: profile.uri.clone(),
        source: profile.source.clone(),
    }
}

fn profile_to(profile: &Profile) -> syzygy_format::Profile {
    syzygy_format::Profile {
        service: profile.service.clone(),
        username: profile.username.clone(),
        uri: profile.uri.clone(),
        source: profile.source.clone(),
    }
}

fn day_from(day: Day) -> Birthday {
    match day {
        Day::Date(date) => Birthday::Date(date),
        Day::MonthDay(month, day) => Birthday::MonthDay { month, day },
    }
}

fn day_to(day: Birthday) -> Day {
    match day {
        Birthday::Date(date) => Day::Date(date),
        Birthday::MonthDay { month, day } => Day::MonthDay(month, day),
    }
}

/// `contact` as its own type, with `extras`, what its card carries beyond
/// cosmic-pim's model.
pub(crate) fn contact_from(contact: &pim::Contact, extras: &CardExtras) -> Contact {
    Contact {
        anniversary: extras.anniversary.map(day_from),
        socials: extras.socials.iter().map(profile_from).collect(),
        chats: extras.chats.iter().map(profile_from).collect(),
        display_name: contact.label(),
        name: Name {
            given: contact.name.given.clone(),
            family: contact.name.family.clone(),
            additional: contact.name.additional.clone(),
            prefix: contact.name.prefix.clone(),
            suffix: contact.name.suffix.clone(),
        },
        nicknames: contact.nicknames.clone(),
        emails: contact.emails.iter().map(labeled_from).collect(),
        phones: contact.phones.iter().map(labeled_from).collect(),
        urls: contact.urls.iter().map(labeled_from).collect(),
        addresses: contact.addresses.iter().map(address_from).collect(),
        organisation: contact.organisation.clone(),
        departments: contact.organisation_units.clone(),
        title: contact.title.clone(),
        note: contact.note.clone(),
        birthday: contact.birthday.map(Birthday::Date).or_else(|| {
            contact
                .birthday_month_day
                .map(|(month, day)| Birthday::MonthDay { month, day })
        }),
        categories: contact.categories.clone(),
    }
}

/// What `contact` carries beyond cosmic-pim's model, as syzygy-format
/// writes it.
pub(crate) fn card_extras(contact: &Contact) -> CardExtras {
    CardExtras {
        socials: contact.socials.iter().map(profile_to).collect(),
        chats: contact.chats.iter().map(profile_to).collect(),
        anniversary: contact.anniversary.map(day_to),
    }
}

pub(crate) fn apply_contact(target: &mut pim::Contact, before: &Contact, after: &Contact) {
    if before.display_name != after.display_name {
        target.display_name.clone_from(&after.display_name);
    }
    if before.name != after.name {
        target.name = pim::StructuredName {
            family: after.name.family.clone(),
            given: after.name.given.clone(),
            additional: after.name.additional.clone(),
            prefix: after.name.prefix.clone(),
            suffix: after.name.suffix.clone(),
        };
    }
    if before.nicknames != after.nicknames {
        target.nicknames.clone_from(&after.nicknames);
    }
    if before.emails != after.emails {
        target.emails = after.emails.iter().map(labeled_to).collect();
    }
    if before.phones != after.phones {
        target.phones = after.phones.iter().map(labeled_to).collect();
    }
    if before.urls != after.urls {
        target.urls = after.urls.iter().map(labeled_to).collect();
    }
    if before.addresses != after.addresses {
        target.addresses = after.addresses.iter().map(address_to).collect();
    }
    if before.organisation != after.organisation {
        target.organisation.clone_from(&after.organisation);
    }
    if before.departments != after.departments {
        target.organisation_units.clone_from(&after.departments);
    }
    if before.title != after.title {
        target.title.clone_from(&after.title);
    }
    if before.note != after.note {
        target.note.clone_from(&after.note);
    }
    if before.birthday != after.birthday {
        (target.birthday, target.birthday_month_day) = match after.birthday {
            None => (None, None),
            Some(Birthday::Date(date)) => (Some(date), None),
            Some(Birthday::MonthDay { month, day }) => (None, Some((month, day))),
        };
    }
    if before.categories != after.categories {
        target.categories.clone_from(&after.categories);
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, NaiveDate};
    use cosmic_pim_core::{ical, vcard};

    use super::*;

    const SERIES: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Weird//EN\r\nBEGIN:VEVENT\r\nUID:s\r\nDTSTAMP:20261001T000000Z\r\nDTSTART;TZID=Europe/Athens:20261005T090000\r\nDTEND;TZID=Europe/Athens:20261005T100000\r\nRRULE:WKST=SU;FREQ=WEEKLY;COUNT=5\r\nSUMMARY:Before\r\nSTATUS:TENTATIVE\r\nATTENDEE;CN=Bob;PARTSTAT=ACCEPTED;ROLE=CHAIR:mailto:bob@example.org\r\nX-VENDOR;X-P=1:keep me\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    const TASK: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Weird//EN\r\nBEGIN:VTODO\r\nUID:t\r\nDTSTAMP:20261001T000000Z\r\nSUMMARY:Water the plants\r\nPRIORITY:2\r\nDUE;VALUE=DATE:20261003\r\nX-VENDOR:keep me\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

    const CARD: &str = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:c\r\nFN:Ada Lovelace\r\nN:Lovelace;Ada;;;\r\nEMAIL;TYPE=work;PREF=1;PID=1.1:ada@example.org\r\nitem1.EMAIL:ada@home.example\r\nitem1.X-ABLabel:Summer house\r\nBDAY:--1210\r\nX-VENDOR:keep me\r\nEND:VCARD\r\n";

    fn series() -> pim::Event {
        ical::parse_ics(SERIES, "personal", "").remove(0)
    }

    /// cosmic-pim's patchers stamp DTSTAMP and LAST-MODIFIED on every save,
    /// so the test is on the parsed value: an own value handed back
    /// untouched changes nothing in it.
    #[test]
    fn nothing_changed_changes_nothing() {
        let master = series();
        let own = event_from(&master, series_repeat(&master));
        let mut target = master.clone();
        apply_event(&mut target, &own, &own.clone());
        assert_eq!(format!("{target:?}"), format!("{master:?}"));

        let todo = ical::parse_todos(TASK, "personal", "").remove(0);
        let own = todo_from(&todo);
        let mut target = todo.clone();
        apply_todo(&mut target, &own, &own.clone());
        assert_eq!(target, todo);

        let contact = vcard::parse_vcards(CARD, "friends", "").remove(0);
        let own = contact_from(&contact, &CardExtras::default());
        let mut target = contact.clone();
        apply_contact(&mut target, &own, &own.clone());
        assert_eq!(target, contact);
    }

    #[test]
    fn a_series_reads_as_its_simple_rule_and_keeps_its_spelling() {
        let master = series();
        let mut own = event_from(&master, series_repeat(&master));
        let Repeat::Every(mut recurrence) = own.repeat.clone() else {
            panic!("not simple: {:?}", own.repeat);
        };
        assert_eq!(recurrence.freq, Freq::Weekly);
        assert_eq!(recurrence.until, Until::Count(5));

        let before = own.clone();
        recurrence.until = Until::Count(8);
        own.repeat = Repeat::Every(recurrence);
        let mut target = master.clone();
        apply_event(&mut target, &before, &own);
        // The parser spells the rule its own way; the part that changed is the
        // only one that differs from it.
        let was = master.rrule.clone().unwrap();
        assert_eq!(target.rrule, Some(was.replace("COUNT=5", "COUNT=8")));
    }

    #[test]
    fn an_edit_keeps_what_the_types_do_not_carry() {
        let master = series();
        let before = event_from(&master, series_repeat(&master));
        let mut after = before.clone();
        after.summary = "After".into();
        after.alarms = vec![Duration::minutes(-15)];
        let mut target = master.clone();
        apply_event(&mut target, &before, &after);
        let text = ical::upsert_vevent(SERIES, &target);

        assert!(text.contains("SUMMARY:After\r\n"), "{text}");
        assert!(text.contains("TRIGGER:-PT15M"), "{text}");
        for kept in [
            "PRODID:-//Weird//EN\r\n",
            "STATUS:TENTATIVE\r\n",
            "X-VENDOR;X-P=1:keep me\r\n",
            "ATTENDEE;CN=Bob;PARTSTAT=ACCEPTED;ROLE=CHAIR:mailto:bob@example.org\r\n",
        ] {
            assert!(text.contains(kept), "lost {kept:?} in {text}");
        }
    }

    #[test]
    fn an_attendee_whose_answer_changed_is_written_from_its_fields() {
        let master = series();
        let before = event_from(&master, series_repeat(&master));
        assert_eq!(before.attendees[0].status, Some(Participation::Accepted));
        let mut after = before.clone();
        after.attendees[0].status = Some(Participation::Declined);
        let mut target = master.clone();
        apply_event(&mut target, &before, &after);
        let text = ical::upsert_vevent(SERIES, &target);
        assert!(text.contains("PARTSTAT=DECLINED"), "{text}");
        assert!(!text.contains("PARTSTAT=ACCEPTED"), "{text}");
    }

    #[test]
    fn a_task_edit_changes_its_lines_alone() {
        let todo = ical::parse_todos(TASK, "personal", "").remove(0);
        let before = todo_from(&todo);
        assert_eq!(before.priority, Some(2));
        assert_eq!(
            before.due,
            Some(Time::Date(NaiveDate::from_ymd_opt(2026, 10, 3).unwrap()))
        );
        let mut after = before.clone();
        after.set_done(true);
        let mut target = todo.clone();
        apply_todo(&mut target, &before, &after);
        let text = ical::upsert_vtodo(TASK, &target);
        assert!(text.contains("STATUS:COMPLETED\r\n"), "{text}");
        assert!(text.contains("PERCENT-COMPLETE:100\r\n"), "{text}");
        assert!(text.contains("X-VENDOR:keep me\r\n"), "{text}");
        assert!(text.contains("PRIORITY:2\r\n"), "{text}");
    }

    #[test]
    fn a_contact_edit_keeps_parameters_groups_and_the_rest() {
        let contact = vcard::parse_vcards(CARD, "friends", "").remove(0);
        let before = contact_from(&contact, &CardExtras::default());
        assert_eq!(before.display_name, "Ada Lovelace");
        assert_eq!(
            before.birthday,
            Some(Birthday::MonthDay { month: 12, day: 10 })
        );
        assert!(before.emails.iter().any(|email| email.preferred));

        let mut after = before.clone();
        after.title = Some("Analyst".into());
        after
            .phones
            .push(Labeled::with_kinds("+44 20 1234", &["cell"]));
        let mut target = contact.clone();
        apply_contact(&mut target, &before, &after);
        let text = vcard::patch_vcard(CARD, &target).unwrap();

        assert!(text.contains("TITLE:Analyst\r\n"), "{text}");
        assert!(text.contains("TEL;TYPE=cell:+44 20 1234\r\n"), "{text}");
        for kept in [
            "EMAIL;TYPE=work;PREF=1;PID=1.1:ada@example.org\r\n",
            "item1.EMAIL:ada@home.example\r\n",
            "item1.X-ABLabel:Summer house\r\n",
            "BDAY:--1210\r\n",
            "X-VENDOR:keep me\r\n",
        ] {
            assert!(text.contains(kept), "lost {kept:?} in {text}");
        }
    }
}
