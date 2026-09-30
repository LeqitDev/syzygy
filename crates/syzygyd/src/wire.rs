// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! From cosmic-pim's model types to the structs that cross the bus.

use chrono::{
    DateTime, Duration, LocalResult, NaiveDate, NaiveDateTime, Offset, SecondsFormat, TimeZone, Utc,
};
use std::collections::BTreeMap;

use chrono_tz::Tz;
use cosmic_pim_core::model::{self, CalendarMeta, Contact, EventTime, Todo};
use syzygy_proto::{
    Collection, CollectionKind, ContactSummary, Occurrence, TodoStatus, TodoSummary,
};

/// A collection as `List` shows it; `owners` names the account each bound
/// href belongs to.
pub fn collection(
    kind: CollectionKind,
    meta: &CalendarMeta,
    owners: &BTreeMap<String, String>,
) -> Collection {
    let account = if cosmic_pim_caldav::is_local_only(&meta.path) {
        None
    } else {
        cosmic_pim_caldav::VdirStore::open(meta.clone())
            .ok()
            .and_then(|store| store.href().and_then(|href| owners.get(href).cloned()))
    };
    Collection {
        kind,
        id: meta.id.clone(),
        name: meta.name.clone(),
        color: meta.color.to_hex(),
        read_only: meta.read_only,
        account: account.unwrap_or_default(),
        feed: cosmic_pim_caldav::feed::is_feed(&meta.path),
    }
}

/// An occurrence, whose naive times are local to `local`.
pub fn occurrence(occurrence: &model::Occurrence, local: Tz, revision: &str) -> Occurrence {
    let (start, end) = if occurrence.all_day {
        (date(occurrence.start.date()), date(occurrence.end.date()))
    } else {
        (zoned(occurrence.start, local), zoned(occurrence.end, local))
    };
    Occurrence {
        calendar: occurrence.calendar_id.clone(),
        uid: occurrence.uid.clone(),
        recurrence_id: occurrence.recurrence_id.map(utc).unwrap_or_default(),
        all_day: occurrence.all_day,
        start,
        end,
        summary: occurrence.summary.clone(),
        location: occurrence.location.clone().unwrap_or_default(),
        revision: revision.to_owned(),
    }
}

/// A task.
pub fn todo(todo: &Todo, revision: &str) -> TodoSummary {
    TodoSummary {
        calendar: todo.calendar_id.clone(),
        uid: todo.uid.clone(),
        summary: todo.summary.clone(),
        status: match todo.status {
            model::TodoStatus::NeedsAction => TodoStatus::NeedsAction,
            model::TodoStatus::InProcess => TodoStatus::InProcess,
            model::TodoStatus::Completed => TodoStatus::Completed,
            model::TodoStatus::Cancelled => TodoStatus::Cancelled,
        },
        start: todo.start.as_ref().map(event_time).unwrap_or_default(),
        due: todo.due.as_ref().map(event_time).unwrap_or_default(),
        completed: todo.completed.map(utc).unwrap_or_default(),
        priority: todo.priority,
        percent_complete: todo.percent_complete,
        parent: todo.related_to.clone().unwrap_or_default(),
        categories: todo.categories.clone(),
        revision: revision.to_owned(),
    }
}

/// A contact.
pub fn contact(contact: &Contact, revision: &str) -> ContactSummary {
    ContactSummary {
        book: contact.addressbook_id.clone(),
        uid: contact.uid.clone(),
        display_name: contact.label(),
        organisation: contact.organisation.clone().unwrap_or_default(),
        emails: contact.emails.iter().map(|e| e.value.clone()).collect(),
        phones: contact.phones.iter().map(|p| p.value.clone()).collect(),
        is_group: contact.is_group,
        revision: revision.to_owned(),
    }
}

/// A date as the bus writes it, `2026-10-01`.
pub fn date(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

/// Reads a date the way the bus writes it.
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// A task's or an event's own time: a date, a floating time without an
/// offset, or a zoned time with the offset it has in its zone.
pub fn event_time(time: &EventTime) -> String {
    match time {
        EventTime::Date(day) => date(*day),
        EventTime::Floating(naive) => naive.format("%Y-%m-%dT%H:%M:%S").to_string(),
        EventTime::Zoned(naive, zone) => zoned(*naive, *zone),
    }
}

/// A wall-clock time in `zone`, with its offset. A time the clocks skip over
/// when they spring forward is read as the same distance past the gap, as
/// RFC 5545 has it; a time they pass twice is the earlier one.
fn zoned(naive: NaiveDateTime, zone: Tz) -> String {
    local(naive, zone).to_rfc3339_opts(SecondsFormat::Secs, false)
}

/// The instant a wall-clock time in `zone` names, read as [`zoned`] reads it.
pub fn instant(naive: NaiveDateTime, zone: Tz) -> DateTime<Utc> {
    local(naive, zone).with_timezone(&Utc)
}

fn local(naive: NaiveDateTime, zone: Tz) -> DateTime<Tz> {
    match zone.from_local_datetime(&naive) {
        LocalResult::Single(instant) | LocalResult::Ambiguous(instant, _) => instant,
        LocalResult::None => {
            // Gaps are an hour nearly everywhere; the offset before the gap
            // carries the time across it.
            let before = zone.offset_from_utc_datetime(&(naive - Duration::hours(3)));
            let utc = naive - before.fix();
            zone.from_utc_datetime(&utc)
        }
    }
}

pub fn utc(instant: DateTime<Utc>) -> String {
    instant.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use chrono_tz::Europe::Berlin;

    use super::*;

    fn naive(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M").unwrap()
    }

    #[test]
    fn zoned_times_carry_the_offset_of_their_day() {
        assert_eq!(
            zoned(naive("2026-10-24T09:00"), Berlin),
            "2026-10-24T09:00:00+02:00"
        );
        assert_eq!(
            zoned(naive("2026-10-26T09:00"), Berlin),
            "2026-10-26T09:00:00+01:00"
        );
    }

    #[test]
    fn times_in_a_gap_move_past_it_and_repeated_times_take_the_first() {
        // Berlin springs from 02:00 to 03:00 on 29 March 2026.
        assert_eq!(
            zoned(naive("2026-03-29T02:30"), Berlin),
            "2026-03-29T03:30:00+02:00"
        );
        // And falls back from 03:00 to 02:00 on 25 October 2026.
        assert_eq!(
            zoned(naive("2026-10-25T02:30"), Berlin),
            "2026-10-25T02:30:00+02:00"
        );
    }

    #[test]
    fn event_times_keep_their_kind() {
        assert_eq!(
            event_time(&EventTime::Date(
                NaiveDate::from_ymd_opt(2026, 10, 1).unwrap()
            )),
            "2026-10-01"
        );
        assert_eq!(
            event_time(&EventTime::Floating(naive("2026-10-01T09:00"))),
            "2026-10-01T09:00:00"
        );
        assert_eq!(
            event_time(&EventTime::Zoned(naive("2026-10-01T09:00"), Tz::UTC)),
            "2026-10-01T09:00:00+00:00"
        );
    }

    #[test]
    fn dates_round_trip_and_nothing_else_parses() {
        let day = parse_date("2026-02-28").unwrap();
        assert_eq!(date(day), "2026-02-28");
        assert_eq!(parse_date("2026-02-30"), None);
        assert_eq!(parse_date("tomorrow"), None);
    }
}
