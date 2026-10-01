// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! What a VEVENT says beyond cosmic-pim's model: its status, whether it
//! makes its time busy, its privacy, its categories, link and colour, and
//! where to join it.
//!
//! cosmic-pim keeps these lines in `Event::other`, which is where they are
//! read from. A patch of an existing event never rewrites `other`, so they
//! are written by patching the event's component once cosmic-pim has
//! written its own fields.
//!
//! - `STATUS`, `TRANSP` and `CLASS` are RFC 5545's (§3.8.1.11, §3.8.2.7,
//!   §3.8.1.3), and so are `CATEGORIES` and `URL`.
//! - `COLOR` and `CONFERENCE` are RFC 7986's (§5.9, §5.11). Google writes
//!   its Meet link as `X-GOOGLE-CONFERENCE`, which reads as a conference too.

use std::collections::BTreeMap;

use cosmic_pim_core::ical;
use cosmic_pim_core::model::EventTime;
use cosmic_pim_core::patch::{ContentLine, Edit, logical_lines, patch_nth_component};

use crate::line;

const CONFERENCE: &str = "CONFERENCE";
const GOOGLE_CONFERENCE: &str = "X-GOOGLE-CONFERENCE";

/// What an event carries beyond cosmic-pim's model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventExtras {
    /// `STATUS`, uppercased: `TENTATIVE`, `CONFIRMED` or `CANCELLED`.
    pub status: Option<String>,
    /// Whether `TRANSP` says the event leaves its time free.
    pub transparent: bool,
    /// `CLASS`, uppercased: `PUBLIC`, `PRIVATE` or `CONFIDENTIAL`.
    pub class: Option<String>,
    /// Categories, in the file's order.
    pub categories: Vec<String>,
    /// A link about the event.
    pub url: Option<String>,
    /// A CSS colour name.
    pub color: Option<String>,
    /// Where to join it: video calls, phone bridges, chats.
    pub conferences: Vec<Conference>,
}

/// Somewhere to join an event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conference {
    /// Its address: `https://meet.jit.si/…`, `tel:…`.
    pub uri: String,
    /// What to call it.
    pub label: Option<String>,
    /// What it offers, lowercased: `audio`, `video`, `chat`, `phone`,
    /// `screen`, `moderator`, `feed`.
    pub features: Vec<String>,
    /// The line this was read from.
    pub source: Option<ConferenceSource>,
}

/// Where a [`Conference`] was read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConferenceSource {
    property: String,
    line: String,
    others: Vec<String>,
    read: (String, Option<String>, Vec<String>),
}

impl Conference {
    fn fields(&self) -> (String, Option<String>, Vec<String>) {
        (self.uri.clone(), self.label.clone(), self.features.clone())
    }
}

/// The extras among an event's other lines, `Event::other`.
#[must_use]
pub fn read_event(other: &[String]) -> EventExtras {
    let mut extras = EventExtras::default();
    for text in other {
        let Some(line) = line::one(text) else {
            continue;
        };
        let value = line.value().trim();
        match line.name().as_str() {
            "STATUS" if extras.status.is_none() => {
                extras.status = word(value);
            }
            "TRANSP" => extras.transparent = value.eq_ignore_ascii_case("TRANSPARENT"),
            "CLASS" if extras.class.is_none() => extras.class = word(value),
            "CATEGORIES" => extras.categories.extend(line::unescape_list(value)),
            "URL" if extras.url.is_none() => extras.url = given(&line::unescape(value)),
            "COLOR" if extras.color.is_none() => extras.color = given(&line::unescape(value)),
            CONFERENCE | GOOGLE_CONFERENCE => extras.conferences.push(conference(&line)),
            _ => {}
        }
    }
    extras
}

fn word(value: &str) -> Option<String> {
    given(value).map(|value| value.to_ascii_uppercase())
}

fn given(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn conference(line: &ContentLine<'_>) -> Conference {
    let params = line::params(line.params());
    let label = line::first(&params, &["LABEL"]).and_then(|(_, label)| given(label));
    let features: Vec<String> = params
        .iter()
        .filter(|param| param.name == "FEATURE")
        .flat_map(|param| param.values.iter())
        .map(|feature| feature.trim().to_ascii_lowercase())
        .filter(|feature| !feature.is_empty())
        .collect();
    let uri = line::unescape(line.value().trim());
    Conference {
        source: Some(ConferenceSource {
            property: line.name(),
            line: line.unfolded().to_owned(),
            others: params
                .iter()
                .filter(|param| !matches!(param.name.as_str(), "VALUE" | "LABEL" | "FEATURE"))
                .map(|param| param.text.clone())
                .collect(),
            read: (uri.clone(), label.clone(), features.clone()),
        }),
        uri,
        label,
        features,
    }
}

/// Which VEVENT of `text`, counted in text order, is the one with this UID
/// and this RECURRENCE-ID, as cosmic-pim finds it to patch.
///
/// Each component is read with the rest of the document but its siblings, so
/// its RECURRENCE-ID is read in the zones the document defines. Both halves
/// of the identity count: two one-off events in a file both have no
/// RECURRENCE-ID.
#[must_use]
pub fn vevent_index(text: &str, uid: &str, recurrence_id: Option<EventTime>) -> Option<usize> {
    let lines = logical_lines(text);
    let events = top_level_vevents(&lines);
    events.iter().position(|&(start, end)| {
        let alone: String = lines
            .iter()
            .enumerate()
            .filter(|&(i, _)| {
                (i >= start && i <= end)
                    || !events
                        .iter()
                        .any(|&(other, until)| i >= other && i <= until)
            })
            .map(|(_, line)| line.raw())
            .collect();
        ical::parse_ics(&alone, "", "")
            .into_iter()
            .next()
            .is_some_and(|event| event.uid == uid && event.recurrence_id == recurrence_id)
    })
}

/// The line ranges of the VEVENTs directly inside the VCALENDAR.
fn top_level_vevents(lines: &[ContentLine<'_>]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut open = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some(name) = line.begins() {
            depth += 1;
            if depth == 2 {
                open = Some((name, i));
            }
        } else if line.ends().is_some() {
            if depth == 2
                && let Some((name, start)) = open.take()
                && name == "VEVENT"
            {
                out.push((start, i));
            }
            depth = depth.saturating_sub(1);
        }
    }
    out
}

/// `text` with the event `uid` at `recurrence_id` changed from `before` to
/// `after`, where its extras differ. `None` when there is no such event.
#[must_use]
pub fn patch_event(
    text: &str,
    uid: &str,
    recurrence_id: Option<EventTime>,
    before: &EventExtras,
    after: &EventExtras,
) -> Option<String> {
    if before == after {
        return Some(text.to_owned());
    }
    let mut edits = BTreeMap::new();
    let mut one = |name: &str, value: Option<String>| {
        let edit = match value {
            Some(value) => Edit::set(vec![format!("{name}:{value}")]),
            None => Edit::remove(),
        };
        edits.insert(name.to_owned(), edit);
    };
    if before.status != after.status {
        one(
            "STATUS",
            after.status.as_deref().map(str::to_ascii_uppercase),
        );
    }
    if before.transparent != after.transparent {
        let transp = if after.transparent {
            "TRANSPARENT"
        } else {
            "OPAQUE"
        };
        one("TRANSP", Some(transp.to_owned()));
    }
    if before.class != after.class {
        one("CLASS", after.class.as_deref().map(str::to_ascii_uppercase));
    }
    if before.categories != after.categories {
        let list: Vec<String> = after
            .categories
            .iter()
            .filter(|category| !category.trim().is_empty())
            .map(|category| line::escape(category))
            .collect();
        one("CATEGORIES", (!list.is_empty()).then(|| list.join(",")));
    }
    if before.url != after.url {
        one("URL", after.url.clone());
    }
    if before.color != after.color {
        one("COLOR", after.color.as_deref().map(line::escape));
    }
    if before.conferences != after.conferences {
        let mut lines: BTreeMap<&str, Vec<String>> =
            [(CONFERENCE, Vec::new()), (GOOGLE_CONFERENCE, Vec::new())].into();
        for conference in &after.conferences {
            let property = match &conference.source {
                Some(source) if source.property == GOOGLE_CONFERENCE => GOOGLE_CONFERENCE,
                _ => CONFERENCE,
            };
            let line = match &conference.source {
                Some(source) if source.read == conference.fields() => source.line.clone(),
                _ => conference_line(conference, property),
            };
            lines.entry(property).or_default().push(line);
        }
        for (property, lines) in lines {
            edits.insert(property.to_owned(), Edit::set(lines));
        }
    }

    let index = vevent_index(text, uid, recurrence_id)?;
    patch_nth_component(text, "VEVENT", index, &edits)
}

fn conference_line(conference: &Conference, property: &str) -> String {
    let others = conference
        .source
        .iter()
        .flat_map(|source| source.others.iter())
        .map(|param| format!(";{param}"));
    if property == GOOGLE_CONFERENCE {
        let others: String = others.collect();
        return format!("{property}{others}:{}", conference.uri);
    }
    // RFC 7986 requires the value type. FEATURE is a list, so it is written
    // as one rather than quoted whole.
    let mut params = vec![";VALUE=URI".to_owned()];
    let features: Vec<String> = conference
        .features
        .iter()
        .map(|feature| {
            feature
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect::<String>()
                .to_ascii_uppercase()
        })
        .filter(|feature| !feature.is_empty())
        .collect();
    if !features.is_empty() {
        params.push(format!(";FEATURE={}", features.join(",")));
    }
    if let Some(label) = &conference.label {
        params.push(format!(";{}", line::param_text("LABEL", label)));
    }
    params.extend(others);
    format!("{property}{}:{}", params.concat(), conference.uri)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text with its folded lines joined, to look for lines in.
    fn unfold(text: &str) -> String {
        text.replace("\r\n ", "")
    }
    use chrono::NaiveDate;

    const SERIES: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Weird//EN\r\n\
        BEGIN:VEVENT\r\nUID:s\r\nDTSTAMP:20261001T000000Z\r\n\
        DTSTART:20261005T090000Z\r\nDTEND:20261005T100000Z\r\nRRULE:FREQ=WEEKLY\r\n\
        SUMMARY:Standup\r\nSTATUS:CONFIRMED\r\nCATEGORIES:work,daily\\, short\r\n\
        CONFERENCE;VALUE=URI;FEATURE=AUDIO,VIDEO;LABEL=Jitsi;X-P=1:https://meet.jit.si/standup\r\n\
        X-GOOGLE-CONFERENCE:https://meet.google.com/abc-defg-hij\r\n\
        END:VEVENT\r\n\
        BEGIN:VEVENT\r\nUID:s\r\nDTSTAMP:20261001T000000Z\r\n\
        RECURRENCE-ID:20261012T090000Z\r\n\
        DTSTART:20261012T100000Z\r\nDTEND:20261012T110000Z\r\nSUMMARY:Standup, later\r\n\
        END:VEVENT\r\n\
        BEGIN:VEVENT\r\nUID:stranger\r\nDTSTAMP:20261001T000000Z\r\n\
        RECURRENCE-ID:20261012T090000Z\r\n\
        DTSTART:20261012T100000Z\r\nDTEND:20261012T110000Z\r\nSUMMARY:Not ours\r\n\
        END:VEVENT\r\n\
        END:VCALENDAR\r\n";

    fn rid() -> Option<EventTime> {
        let start = NaiveDate::from_ymd_opt(2026, 10, 12)
            .and_then(|date| date.and_hms_opt(9, 0, 0))
            .map(|time| EventTime::Zoned(time, chrono_tz::UTC));
        assert!(start.is_some());
        start
    }

    fn extras(text: &str, index: usize) -> EventExtras {
        read_event(&ical::parse_ics(text, "", "")[index].other)
    }

    #[test]
    fn the_extras_read() {
        let read = extras(SERIES, 0);
        assert_eq!(read.status.as_deref(), Some("CONFIRMED"));
        assert!(!read.transparent);
        assert_eq!(read.categories, ["work", "daily, short"]);
        assert_eq!(read.conferences.len(), 2);
        assert_eq!(read.conferences[0].uri, "https://meet.jit.si/standup");
        assert_eq!(read.conferences[0].label.as_deref(), Some("Jitsi"));
        assert_eq!(read.conferences[0].features, ["audio", "video"]);
        assert_eq!(
            read.conferences[1].uri,
            "https://meet.google.com/abc-defg-hij"
        );
    }

    #[test]
    fn the_component_is_found_by_uid_and_recurrence_id() {
        assert_eq!(vevent_index(SERIES, "s", None), Some(0));
        assert_eq!(vevent_index(SERIES, "s", rid()), Some(1));
        assert_eq!(vevent_index(SERIES, "stranger", rid()), Some(2));
        assert_eq!(vevent_index(SERIES, "nobody", None), None);
    }

    #[test]
    fn nothing_changed_changes_nothing() {
        let read = extras(SERIES, 0);
        assert_eq!(
            patch_event(SERIES, "s", None, &read, &read).as_deref(),
            Some(SERIES)
        );
    }

    #[test]
    fn changed_extras_are_written_and_the_rest_stays() {
        let before = extras(SERIES, 0);
        let mut after = before.clone();
        after.status = Some("cancelled".into());
        after.transparent = true;
        after.class = Some("PRIVATE".into());
        after.categories = vec!["work".into(), "a; b".into()];
        after.url = Some("https://example.org/standup".into());
        after.color = Some("turquoise".into());
        after.conferences[0].label = Some("Jitsi, room 2".into());
        // Listed where it will be read back: with the other CONFERENCE line,
        // before Google's.
        after.conferences.insert(
            1,
            Conference {
                uri: "tel:+1-555-0100".into(),
                features: vec!["phone".into()],
                ..Conference::default()
            },
        );
        let out = unfold(&patch_event(SERIES, "s", None, &before, &after).unwrap());
        let master = &out[..out.find("END:VEVENT").unwrap()];
        for line in [
            "STATUS:CANCELLED\r\n",
            "TRANSP:TRANSPARENT\r\n",
            "CLASS:PRIVATE\r\n",
            "CATEGORIES:work,a\\; b\r\n",
            "URL:https://example.org/standup\r\n",
            "COLOR:turquoise\r\n",
            "CONFERENCE;VALUE=URI;FEATURE=AUDIO,VIDEO;LABEL=\"Jitsi, room 2\";X-P=1:https://meet.jit.si/standup\r\n",
            "CONFERENCE;VALUE=URI;FEATURE=PHONE:tel:+1-555-0100\r\n",
            "X-GOOGLE-CONFERENCE:https://meet.google.com/abc-defg-hij\r\n",
            "RRULE:FREQ=WEEKLY\r\n",
        ] {
            assert!(master.contains(line), "{line} missing from\n{master}");
        }
        after.status = Some("CANCELLED".into());
        assert_eq!(plain(extras(&out, 0)), plain(after));
        let siblings = |text: &str| text[text.find("RECURRENCE-ID").unwrap()..].to_owned();
        assert_eq!(siblings(&out), siblings(SERIES), "a sibling changed");
    }

    /// Without where each conference was read from.
    fn plain(mut extras: EventExtras) -> EventExtras {
        for conference in &mut extras.conferences {
            conference.source = None;
        }
        extras
    }

    #[test]
    fn an_override_is_patched_and_not_the_stranger_with_its_rid() {
        let before = extras(SERIES, 1);
        let after = EventExtras {
            status: Some("TENTATIVE".into()),
            ..before.clone()
        };
        let out = unfold(&patch_event(SERIES, "s", rid(), &before, &after).unwrap());
        let stranger = out.find("UID:stranger").unwrap();
        let tentative = out.find("STATUS:TENTATIVE").unwrap();
        assert!(tentative < stranger, "{out}");
        assert_eq!(out.matches("STATUS:TENTATIVE").count(), 1);
        assert_eq!(extras(&out, 1).status.as_deref(), Some("TENTATIVE"));
        assert_eq!(extras(&out, 2).status, None);
    }

    #[test]
    fn cleared_extras_go() {
        let before = extras(SERIES, 0);
        let after = EventExtras::default();
        let out = unfold(&patch_event(SERIES, "s", None, &before, &after).unwrap());
        let master = &out[..out.find("END:VEVENT").unwrap()];
        assert!(!master.contains("STATUS"), "{master}");
        assert!(!master.contains("CATEGORIES"), "{master}");
        assert!(!master.contains("CONFERENCE"), "{master}");
        assert_eq!(extras(&out, 0), EventExtras::default());
    }
}
