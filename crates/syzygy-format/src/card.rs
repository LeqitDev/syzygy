// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! What a vCard says beyond cosmic-pim's model: social profiles, chat
//! accounts and an anniversary.
//!
//! # Spellings
//!
//! - Social profiles are RFC 9554's `SOCIALPROFILE`, its service in
//!   `SERVICE-TYPE` and the username in `USERNAME`, or, without a link, as
//!   the value with `VALUE=text`. Apple writes `X-SOCIALPROFILE` on 3.0 cards,
//!   the service as its `TYPE` and the username as `X-USER`.
//! - Chat accounts are `IMPP` (RFC 6350 §6.4.3), with RFC 9554's
//!   `SERVICE-TYPE` and `USERNAME`, or Apple's `X-SERVICE-TYPE`.
//! - An account with no address of its own is Apple's placeholder,
//!   `x-apple:` and the username percent-encoded, on the lines that must be
//!   URIs.
//! - The anniversary is `ANNIVERSARY` (RFC 6350 §6.2.6), `X-ANNIVERSARY` or
//!   `X-EVOLUTION-ANNIVERSARY` on 3.0 cards, or Apple's `X-ABDATE` in a group
//!   whose `X-ABLabel` is `_$!<Anniversary>!$_`.
//!
//! Each is read in all its spellings and written back in the one it had. A
//! new one is written in the card's own dialect.
//!
//! # Grouped entries
//!
//! Apple groups a line with the `X-ABLabel` that names it
//! (`item17.IMPP;X-SERVICE-TYPE=Skype:skype:ada`). cosmic-pim's patcher only
//! rewrites such a line's value, so an edit that changes no more than the
//! value is made in place and the label stays. One that changes more, or a
//! removal, takes the group's lines out, label included, and an edited entry
//! is written again as a line of its own.

use std::collections::BTreeMap;
use std::fmt;

use cosmic_pim_core::patch::{ContentLine, Edit, logical_lines, patch_nth_component};
use cosmic_pim_core::vcard::{self, WriteVersion};

use crate::line::{self, Day, Param};

const SOCIALPROFILE: &str = "SOCIALPROFILE";
const X_SOCIALPROFILE: &str = "X-SOCIALPROFILE";
const IMPP: &str = "IMPP";
/// The properties a whole line of its own carries an anniversary in, in the
/// order they are read.
const ANNIVERSARIES: [&str; 3] = ["ANNIVERSARY", "X-ANNIVERSARY", "X-EVOLUTION-ANNIVERSARY"];
const X_ABDATE: &str = "X-ABDATE";
const X_ABLABEL: &str = "X-ABLABEL";
const APPLE_ANNIVERSARY: &str = "_$!<Anniversary>!$_";
const APPLE_OMIT_YEAR: &str = "X-APPLE-OMIT-YEAR";
/// Apple's address for an account that has none.
const PLACEHOLDER: &str = "x-apple:";

/// An account a contact has somewhere: a social profile or a chat account.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// The service, as the card names it: `Mastodon`, `twitter`, `Matrix`.
    pub service: Option<String>,
    /// The username on it.
    pub username: Option<String>,
    /// The link to the profile, or the chat address (`xmpp:ada@example.org`).
    pub uri: Option<String>,
    /// The line this was read from, so an entry left as it was is written
    /// back as it was.
    pub source: Option<Source>,
}

/// Where a [`Profile`] was read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// Uppercased.
    property: String,
    group: Option<String>,
    /// The line, unfolded.
    line: String,
    /// The parameter names the service and username were in, as spelled.
    service_param: Option<String>,
    username_param: Option<String>,
    /// Whether the value was a username, `VALUE=text`.
    text_valued: bool,
    /// Every other parameter, as written.
    others: Vec<String>,
    /// Service, username and URI as read.
    read: (Option<String>, Option<String>, Option<String>),
}

impl Profile {
    fn fields(&self) -> (Option<String>, Option<String>, Option<String>) {
        (
            self.service.clone(),
            self.username.clone(),
            self.uri.clone(),
        )
    }

    /// The same, with blank fields as none.
    fn tidy(&self) -> Self {
        let tidy = |field: &Option<String>| {
            field
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
        };
        Self {
            service: tidy(&self.service),
            username: tidy(&self.username),
            uri: tidy(&self.uri),
            source: self.source.clone(),
        }
    }

    fn changed(&self) -> bool {
        self.source
            .as_ref()
            .is_none_or(|source| source.read != self.fields())
    }
}

/// What a card carries beyond cosmic-pim's model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardExtras {
    /// Social profiles, in the card's order.
    pub socials: Vec<Profile>,
    /// Chat accounts, in the card's order.
    pub chats: Vec<Profile>,
    /// The anniversary.
    pub anniversary: Option<Day>,
}

/// Why a card couldn't be patched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchError {
    /// The text holds no card with that UID.
    NoCard,
    /// An entry can't be written as it is.
    Invalid(String),
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCard => f.write_str("no such card"),
            Self::Invalid(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for PatchError {}

/// Every card in `text`, in document order, with its UID when it has one.
///
/// Cards are counted as cosmic-pim counts them, so the n-th here is the n-th
/// `vcard::parse_vcards` reads.
#[must_use]
pub fn read_cards(text: &str) -> Vec<(Option<String>, CardExtras)> {
    cards(&logical_lines(text))
        .iter()
        .map(|card| (card.uid(), card.extras()))
        .collect()
}

/// The card `uid` in `text`, or the only card a one-card text has.
#[must_use]
pub fn read_card(text: &str, uid: &str) -> Option<CardExtras> {
    let index = vcard::vcard_index_of(text, uid)?;
    cards(&logical_lines(text)).get(index).map(Card::extras)
}

/// `text` with the card `uid` carrying `after`. Only what differs from what
/// the card carries now is written; every other byte stays.
///
/// # Errors
///
/// [`PatchError::NoCard`] when there is no such card, and
/// [`PatchError::Invalid`] for an entry with neither a link nor a username
/// and a service.
pub fn patch_card(text: &str, uid: &str, after: &CardExtras) -> Result<String, PatchError> {
    let index = vcard::vcard_index_of(text, uid).ok_or(PatchError::NoCard)?;
    let lines = logical_lines(text);
    let all = cards(&lines);
    let card = all.get(index).ok_or(PatchError::NoCard)?;
    let before = card.extras();
    if before == *after {
        return Ok(text.to_owned());
    }
    let version = vcard::version_of_card(text, uid);

    let mut edits = BTreeMap::new();
    let mut drops = Vec::new();
    if before.socials != after.socials || before.chats != after.chats {
        profile_edits(card, after, version, &mut edits, &mut drops)?;
    }
    if before.anniversary != after.anniversary {
        anniversary_edits(card, after.anniversary, version, &mut edits, &mut drops);
    }

    let mut out = if edits.is_empty() {
        text.to_owned()
    } else {
        patch_nth_component(text, "VCARD", index, &edits).ok_or(PatchError::NoCard)?
    };
    if !drops.is_empty() {
        out = drop_groups(&out, index, &drops);
    }
    Ok(out)
}

/* ------------------------------------------------------------------ */
/* Reading                                                            */

/// One card's own lines, those of nested components left out.
struct Card<'a> {
    lines: Vec<&'a ContentLine<'a>>,
}

/// The top-level cards of a document, as `vcard::vcard_index_of` counts them.
fn cards<'a>(lines: &'a [ContentLine<'a>]) -> Vec<Card<'a>> {
    let mut out = Vec::new();
    let mut current: Option<Vec<&ContentLine<'_>>> = None;
    let mut nested = 0usize;
    for line in lines {
        if let Some(component) = line.begins() {
            if current.is_some() {
                nested += 1;
            } else if component.eq_ignore_ascii_case("VCARD") {
                current = Some(Vec::new());
            }
            continue;
        }
        if line.ends().is_some() {
            if nested > 0 {
                nested -= 1;
            } else if let Some(lines) = current.take() {
                out.push(Card { lines });
            }
            continue;
        }
        if nested == 0
            && let Some(lines) = current.as_mut()
        {
            lines.push(line);
        }
    }
    out
}

impl Card<'_> {
    fn uid(&self) -> Option<String> {
        self.lines
            .iter()
            .find(|line| line.name() == "UID")
            .map(|line| line.value().trim().to_owned())
    }

    fn named<'s>(&'s self, name: &'s str) -> impl Iterator<Item = &'s ContentLine<'s>> + 's {
        self.lines
            .iter()
            .copied()
            .filter(move |line| line.name() == name)
    }

    fn extras(&self) -> CardExtras {
        let mut socials = Vec::new();
        let mut chats = Vec::new();
        for line in &self.lines {
            match line.name().as_str() {
                SOCIALPROFILE | X_SOCIALPROFILE => socials.push(profile(line)),
                IMPP => chats.push(profile(line)),
                _ => {}
            }
        }
        CardExtras {
            socials,
            chats,
            anniversary: self.anniversary(),
        }
    }

    fn anniversary(&self) -> Option<Day> {
        ANNIVERSARIES
            .iter()
            .flat_map(|name| self.named(name))
            .filter(|line| line.group().is_none())
            .find_map(|line| day_of(line))
            .or_else(|| {
                self.apple_anniversaries()
                    .into_iter()
                    .find_map(|line| day_of(line))
            })
    }

    /// Apple's `X-ABDATE` lines labelled as an anniversary.
    fn apple_anniversaries(&self) -> Vec<&ContentLine<'_>> {
        self.named(X_ABDATE)
            .filter(|line| {
                line.group().is_some_and(|group| {
                    self.named(X_ABLABEL).any(|label| {
                        label
                            .group()
                            .is_some_and(|other| other.eq_ignore_ascii_case(group))
                            && line::unescape(label.value().trim()) == APPLE_ANNIVERSARY
                    })
                })
            })
            .collect()
    }
}

fn profile(line: &ContentLine<'_>) -> Profile {
    let property = line.name();
    let params = line::params(line.params());
    let service_names: &[&str] = if property == X_SOCIALPROFILE {
        &["SERVICE-TYPE", "X-SERVICE-TYPE", "TYPE"]
    } else {
        &["SERVICE-TYPE", "X-SERVICE-TYPE"]
    };
    let service = line::first(&params, service_names);
    let username = line::first(&params, &["USERNAME", "X-USER"]);
    let text_valued = line::first(&params, &["VALUE"])
        .is_some_and(|(_, value)| value.eq_ignore_ascii_case("text"));

    let value = line::unescape(line.value().trim());
    let placeholder = value
        .get(..PLACEHOLDER.len())
        .filter(|scheme| scheme.eq_ignore_ascii_case(PLACEHOLDER))
        .map(|_| line::percent_decode(&value[PLACEHOLDER.len()..]));
    let given = |text: Option<&str>| {
        text.map(str::trim)
            .filter(|text| !text.is_empty())
            .map(ToOwned::to_owned)
    };
    let (username_value, uri) = if text_valued {
        (given(Some(&value)), None)
    } else if let Some(name) = &placeholder {
        (given(Some(name)), None)
    } else {
        (None, given(Some(&value)))
    };
    let username_read = given(username.map(|(_, name)| name)).or(username_value);
    let service_read = given(service.map(|(_, name)| name));

    let consumed = |param: &Param| {
        service.is_some_and(|(used, _)| std::ptr::eq(used, param))
            || username.is_some_and(|(used, _)| std::ptr::eq(used, param))
            || param.name == "VALUE"
    };
    let source = Source {
        property,
        group: line.group().map(ToOwned::to_owned),
        line: line.unfolded().to_owned(),
        service_param: service.map(|(param, _)| param.spelled().to_owned()),
        username_param: username.map(|(param, _)| param.spelled().to_owned()),
        text_valued,
        others: params
            .iter()
            .filter(|param| !consumed(param))
            .map(|param| param.text.clone())
            .collect(),
        read: (service_read.clone(), username_read.clone(), uri.clone()),
    };
    Profile {
        service: service_read,
        username: username_read,
        uri,
        source: Some(source),
    }
}

/// The day an anniversary line gives. A year Apple marks as left out
/// (`X-APPLE-OMIT-YEAR=1604` with `1604-04-15`) is no year.
fn day_of(line: &ContentLine<'_>) -> Option<Day> {
    let day = line::day(line.value())?;
    let params = line::params(line.params());
    let omitted = line::first(&params, &[APPLE_OMIT_YEAR])
        .and_then(|(_, year)| year.trim().parse::<i32>().ok());
    Some(match day {
        Day::Date(date) if omitted == day.year() => {
            let (month, day) = Day::Date(date).month_day();
            Day::MonthDay(month, day)
        }
        day => day,
    })
}

/* ------------------------------------------------------------------ */
/* Writing profiles                                                   */

fn profile_edits(
    card: &Card<'_>,
    after: &CardExtras,
    version: WriteVersion,
    edits: &mut BTreeMap<String, Edit>,
    drops: &mut Vec<String>,
) -> Result<(), PatchError> {
    let mut ungrouped: BTreeMap<&str, Vec<String>> = [SOCIALPROFILE, X_SOCIALPROFILE, IMPP]
        .map(|p| (p, Vec::new()))
        .into();
    let mut in_place: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    let mut kept_groups: Vec<String> = Vec::new();

    let entries = after
        .socials
        .iter()
        .map(|profile| (profile, false))
        .chain(after.chats.iter().map(|profile| (profile, true)));
    for (profile, chat) in entries {
        let (profile, property) = prepared(profile, chat, version)?;
        let changed = profile.changed();
        let group = profile
            .source
            .as_ref()
            .and_then(|source| source.group.clone());
        match (group, &profile.source) {
            (Some(group), Some(source)) => {
                if !changed {
                    kept_groups.push(group);
                } else if let Some(value) = value_in_place(&profile, source, property) {
                    in_place
                        .entry(property)
                        .or_default()
                        .push((group.clone(), value));
                    kept_groups.push(group);
                } else {
                    // The group goes, label and all, and the entry is written
                    // again on a line of its own.
                    ungrouped
                        .entry(property)
                        .or_default()
                        .push(build(&profile, property, version));
                }
            }
            (_, Some(source)) if !changed => {
                ungrouped
                    .entry(property)
                    .or_default()
                    .push(source.line.clone());
            }
            _ => ungrouped
                .entry(property)
                .or_default()
                .push(build(&profile, property, version)),
        }
    }

    // Grouped entries no longer listed go, with their labels.
    for line in &card.lines {
        if [SOCIALPROFILE, X_SOCIALPROFILE, IMPP].contains(&line.name().as_str())
            && let Some(group) = line.group()
            && !kept_groups
                .iter()
                .any(|kept| kept.eq_ignore_ascii_case(group))
            && !drops
                .iter()
                .any(|dropped: &String| dropped.eq_ignore_ascii_case(group))
        {
            drops.push(group.to_owned());
        }
    }

    for (property, lines) in ungrouped {
        let now: Vec<String> = card
            .named(property)
            .filter(|line| line.group().is_none())
            .map(|line| line.unfolded().to_owned())
            .collect();
        let groups = in_place.remove(property).unwrap_or_default();
        if lines == now && groups.is_empty() {
            continue;
        }
        let mut edit = if lines == now {
            Edit::groups_only()
        } else {
            Edit::set(lines)
        };
        for (group, value) in groups {
            edit = edit.with_group(group, value);
        }
        edits.insert(property.to_owned(), edit);
    }
    Ok(())
}

/// `profile` tidied, checked if it changed, and the property it goes in.
fn prepared(
    profile: &Profile,
    chat: bool,
    version: WriteVersion,
) -> Result<(Profile, &'static str), PatchError> {
    let mut profile = profile.tidy();
    // An entry moved from one list to the other is a new one there.
    if profile
        .source
        .as_ref()
        .is_some_and(|source| (source.property == IMPP) != chat)
    {
        profile.source = None;
    }
    if profile.changed()
        && profile.uri.is_none()
        && (profile.username.is_none() || profile.service.is_none())
    {
        let what = if chat {
            "chat account"
        } else {
            "social profile"
        };
        return Err(PatchError::Invalid(format!(
            "a {what} needs a link, or a username and the service it is on"
        )));
    }
    let property = match &profile.source {
        Some(source) => property_of(&source.property),
        None if chat => IMPP,
        None if version == WriteVersion::V4 => SOCIALPROFILE,
        None => X_SOCIALPROFILE,
    };
    Ok((profile, property))
}

fn property_of(name: &str) -> &'static str {
    match name {
        SOCIALPROFILE => SOCIALPROFILE,
        X_SOCIALPROFILE => X_SOCIALPROFILE,
        _ => IMPP,
    }
}

/// The value a profile is written with on `property`, escaped, and whether
/// it is a username rather than a URI.
fn value_of(profile: &Profile, property: &str) -> (String, bool) {
    if let Some(uri) = &profile.uri {
        return (uri.clone(), false);
    }
    let username = profile.username.as_deref().unwrap_or_default();
    if property == SOCIALPROFILE {
        (line::escape(username), true)
    } else {
        (
            format!("{PLACEHOLDER}{}", line::percent_encode(username)),
            false,
        )
    }
}

/// The new value of a grouped entry, when changing the value alone says all
/// that changed.
fn value_in_place(profile: &Profile, source: &Source, property: &str) -> Option<String> {
    let (_, username, _) = &source.read;
    let (value, text_valued) = value_of(profile, property);
    let username_fits =
        profile.username == *username || (source.username_param.is_none() && profile.uri.is_none());
    (profile.service == source.read.0 && username_fits && text_valued == source.text_valued)
        .then_some(value)
}

fn build(profile: &Profile, property: &str, version: WriteVersion) -> String {
    let source = profile.source.as_ref();
    let mut params = Vec::new();
    if let Some(service) = &profile.service {
        let name = source
            .and_then(|source| source.service_param.clone())
            .unwrap_or_else(|| {
                match (property, version) {
                    (X_SOCIALPROFILE, _) => "TYPE",
                    (IMPP, WriteVersion::V3) => "X-SERVICE-TYPE",
                    _ => "SERVICE-TYPE",
                }
                .to_owned()
            });
        params.push(line::param_text(&name, service));
    }
    if let Some(username) = &profile.username
        && (profile.uri.is_some() || property == X_SOCIALPROFILE)
    {
        let name = source
            .and_then(|source| source.username_param.clone())
            .unwrap_or_else(|| {
                match (property, version) {
                    (X_SOCIALPROFILE, _) | (IMPP, WriteVersion::V3) => "X-USER",
                    _ => "USERNAME",
                }
                .to_owned()
            });
        params.push(line::param_text(&name, username));
    }
    let (value, text_valued) = value_of(profile, property);
    if text_valued {
        params.push("VALUE=text".to_owned());
    }
    params.extend(
        source
            .iter()
            .flat_map(|source| source.others.iter().cloned()),
    );
    format!("{property}{}:{value}", joined(&params))
}

/* ------------------------------------------------------------------ */
/* Writing the anniversary                                            */

fn anniversary_edits(
    card: &Card<'_>,
    after: Option<Day>,
    version: WriteVersion,
    edits: &mut BTreeMap<String, Edit>,
    drops: &mut Vec<String>,
) {
    let mut written = false;
    for name in ANNIVERSARIES {
        let lines: Vec<&ContentLine<'_>> = card
            .named(name)
            .filter(|line| line.group().is_none())
            .collect();
        let Some(first) = lines.first() else {
            continue;
        };
        let edit = match after {
            Some(day) => {
                written = true;
                Edit::set(vec![anniversary_line(name, first, day, version)])
            }
            None => Edit::remove(),
        };
        edits.insert(name.to_owned(), edit);
    }
    for line in card.apple_anniversaries() {
        let Some(group) = line.group() else {
            continue;
        };
        let params = line::params(line.params());
        let omitted = line::first(&params, &[APPLE_OMIT_YEAR])
            .and_then(|(_, year)| year.trim().parse::<i32>().ok());
        let value = match (after, omitted) {
            (Some(Day::Date(date)), None) => Some(date.format("%Y-%m-%d").to_string()),
            (Some(Day::MonthDay(month, day)), Some(year)) => {
                Some(format!("{year:04}-{month:02}-{day:02}"))
            }
            _ => None,
        };
        match value {
            Some(value) => {
                written = true;
                let edit = edits.remove(X_ABDATE).unwrap_or_else(Edit::groups_only);
                edits.insert(X_ABDATE.to_owned(), edit.with_group(group, value));
            }
            None => drops.push(group.to_owned()),
        }
    }
    if let Some(day) = after
        && !written
    {
        let name = match version {
            WriteVersion::V4 => "ANNIVERSARY",
            WriteVersion::V3 => "X-ANNIVERSARY",
        };
        edits.insert(
            name.to_owned(),
            Edit::set(vec![format!("{name}:{}", spelled(name, day, version))]),
        );
    }
}

/// The line `name` gets for `day`, keeping the parameters of the line it
/// replaces, but for the value type and Apple's left-out year, which the
/// value decides.
fn anniversary_line(name: &str, was: &ContentLine<'_>, day: Day, version: WriteVersion) -> String {
    let params: Vec<String> = line::params(was.params())
        .into_iter()
        .filter(|param| param.name != "VALUE" && param.name != APPLE_OMIT_YEAR)
        .map(|param| param.text)
        .collect();
    format!("{name}{}:{}", joined(&params), spelled(name, day, version))
}

/// Parameters as a line writes them, each after a `;`.
fn joined(params: &[String]) -> String {
    params.iter().fold(String::new(), |mut out, param| {
        out.push(';');
        out.push_str(param);
        out
    })
}

/// A day as cosmic-pim spells a `BDAY`: `19960415` on 4.0, `1996-04-15` on
/// 3.0 and in the 3.0-era `X-` properties, and `--0415` without the year in
/// both, the one year-less spelling that reads back in both.
fn spelled(name: &str, day: Day, version: WriteVersion) -> String {
    match day {
        Day::Date(date) if name == "ANNIVERSARY" && version == WriteVersion::V4 => {
            date.format("%Y%m%d").to_string()
        }
        Day::Date(date) => date.format("%Y-%m-%d").to_string(),
        Day::MonthDay(month, day) => format!("--{month:02}{day:02}"),
    }
}

/// `text` without the lines of `groups` in its `index`-th card.
fn drop_groups(text: &str, index: usize, groups: &[String]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut seen = 0usize;
    let mut inside = false;
    let mut nested = 0usize;
    for line in logical_lines(text) {
        if let Some(component) = line.begins() {
            if inside {
                nested += 1;
            } else if component.eq_ignore_ascii_case("VCARD") {
                inside = seen == index;
                seen += 1;
            }
        } else if line.ends().is_some() {
            if nested > 0 {
                nested -= 1;
            } else {
                inside = false;
            }
        } else if inside
            && nested == 0
            && line
                .group()
                .is_some_and(|group| groups.iter().any(|g| g.eq_ignore_ascii_case(group)))
        {
            continue;
        }
        out.push_str(line.raw());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text with its folded lines joined, to look for lines in.
    fn unfold(text: &str) -> String {
        text.replace("\r\n ", "")
    }
    use chrono::NaiveDate;

    /// Shaped like an iOS export: grouped chat accounts and dates, social
    /// profiles in Apple's spelling.
    const APPLE: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nN:Lovelace;Ada;;;\r\nFN:Ada Lovelace\r\n\
        UID:apple\r\n\
        X-SOCIALPROFILE;type=twitter;x-user=ada:http://twitter.com/ada\r\n\
        X-SOCIALPROFILE;type=Customsocial;x-user=custom user:x-apple:custom%20user\r\n\
        item17.IMPP;X-SERVICE-TYPE=Skype;type=pref:skype:ada\r\n\
        item17.X-ABLabel:Skype\r\n\
        item25.IMPP;X-SERVICE-TYPE=QQ:x-apple:qq\r\n\
        item25.X-ABLabel:QQ\r\n\
        item28.X-ABDATE;type=pref:2013-03-12\r\n\
        item28.X-ABLabel:_$!<Anniversary>!$_\r\n\
        item29.X-ABDATE:2012-03-12\r\n\
        item29.X-ABLabel:_$!<Other>!$_\r\n\
        END:VCARD\r\n";

    const MODERN: &str = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:modern\r\nFN:Ada Lovelace\r\n\
        SOCIALPROFILE;SERVICE-TYPE=Mastodon;USERNAME=ada;PID=1.1:https://example.org/@ada\r\n\
        SOCIALPROFILE;SERVICE-TYPE=SomeSite;VALUE=text:ada94\r\n\
        IMPP;PREF=1:xmpp:ada@example.org\r\n\
        ANNIVERSARY:20130312\r\n\
        X-VENDOR:keep me\r\n\
        END:VCARD\r\n";

    fn social(service: &str, username: &str) -> Profile {
        Profile {
            service: Some(service.into()),
            username: Some(username.into()),
            ..Profile::default()
        }
    }

    fn date(y: i32, m: u32, d: u32) -> Day {
        Day::Date(NaiveDate::from_ymd_opt(y, m, d).unwrap())
    }

    #[test]
    fn apple_spellings_read() {
        let card = read_card(APPLE, "apple").unwrap();
        let fields: Vec<_> = card.socials.iter().map(Profile::fields).collect();
        assert_eq!(
            fields,
            [
                (
                    Some("twitter".into()),
                    Some("ada".into()),
                    Some("http://twitter.com/ada".into())
                ),
                (
                    Some("Customsocial".into()),
                    Some("custom user".into()),
                    None
                ),
            ]
        );
        let chats: Vec<_> = card.chats.iter().map(Profile::fields).collect();
        assert_eq!(
            chats,
            [
                (Some("Skype".into()), None, Some("skype:ada".into())),
                (Some("QQ".into()), Some("qq".into()), None),
            ]
        );
        assert_eq!(card.anniversary, Some(date(2013, 3, 12)));
    }

    #[test]
    fn rfc_9554_spellings_read() {
        let card = read_card(MODERN, "modern").unwrap();
        let fields: Vec<_> = card.socials.iter().map(Profile::fields).collect();
        assert_eq!(
            fields,
            [
                (
                    Some("Mastodon".into()),
                    Some("ada".into()),
                    Some("https://example.org/@ada".into())
                ),
                (Some("SomeSite".into()), Some("ada94".into()), None),
            ]
        );
        assert_eq!(card.chats[0].uri.as_deref(), Some("xmpp:ada@example.org"));
        assert_eq!(card.anniversary, Some(date(2013, 3, 12)));
    }

    #[test]
    fn the_other_anniversary_spellings_read() {
        let card = |line: &str| {
            format!("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:x\r\nFN:x\r\n{line}\r\nEND:VCARD\r\n")
        };
        let read = |line: &str| read_card(&card(line), "x").unwrap().anniversary;
        assert_eq!(read("X-ANNIVERSARY:2013-03-12"), Some(date(2013, 3, 12)));
        assert_eq!(
            read("X-EVOLUTION-ANNIVERSARY:2013-03-12"),
            Some(date(2013, 3, 12))
        );
        assert_eq!(read("ANNIVERSARY:--0312"), Some(Day::MonthDay(3, 12)));
        assert_eq!(
            read(
                "item1.X-ABDATE;X-APPLE-OMIT-YEAR=1604:1604-03-12\r\nitem1.X-ABLabel:_$!<Anniversary>!$_"
            ),
            Some(Day::MonthDay(3, 12))
        );
        assert_eq!(
            read("item1.X-ABDATE:2012-03-12\r\nitem1.X-ABLabel:_$!<Other>!$_"),
            None,
            "another date read as the anniversary"
        );
    }

    #[test]
    fn nothing_changed_changes_nothing() {
        for (text, uid) in [(APPLE, "apple"), (MODERN, "modern")] {
            let card = read_card(text, uid).unwrap();
            assert_eq!(patch_card(text, uid, &card).unwrap(), text);
        }
    }

    #[test]
    fn an_edit_to_one_entry_leaves_the_others_and_keeps_parameters() {
        let mut card = read_card(MODERN, "modern").unwrap();
        card.socials[0].username = Some("countess".into());
        let out = unfold(&patch_card(MODERN, "modern", &card).unwrap());
        assert!(
            out.contains(
                "SOCIALPROFILE;SERVICE-TYPE=Mastodon;USERNAME=countess;PID=1.1:https://example.org/@ada\r\n"
            ),
            "{out}"
        );
        assert!(
            out.contains("SOCIALPROFILE;SERVICE-TYPE=SomeSite;VALUE=text:ada94\r\n"),
            "{out}"
        );
        assert!(
            out.contains("IMPP;PREF=1:xmpp:ada@example.org\r\n"),
            "{out}"
        );
        assert!(out.contains("X-VENDOR:keep me\r\n"), "{out}");
        assert_eq!(
            read_card(&out, "modern").unwrap().socials[0]
                .username
                .as_deref(),
            Some("countess")
        );
    }

    #[test]
    fn new_entries_take_the_cards_dialect() {
        let mut card = read_card(MODERN, "modern").unwrap();
        card.socials.push(social("Discord", "ada_l"));
        card.socials.push(Profile {
            uri: Some("https://www.instagram.com/ada".into()),
            ..social("Instagram", "ada")
        });
        card.chats.push(Profile {
            uri: Some("matrix:u/ada:example.org".into()),
            ..social("Matrix", "@ada:example.org")
        });
        let out = unfold(&patch_card(MODERN, "modern", &card).unwrap());
        assert!(
            out.contains("SOCIALPROFILE;SERVICE-TYPE=Discord;VALUE=text:ada_l\r\n"),
            "{out}"
        );
        assert!(
            out.contains("SOCIALPROFILE;SERVICE-TYPE=Instagram;USERNAME=ada:https://www.instagram.com/ada\r\n"),
            "{out}"
        );
        assert!(
            out.contains(
                "IMPP;SERVICE-TYPE=Matrix;USERNAME=\"@ada:example.org\":matrix:u/ada:example.org\r\n"
            ),
            "{out}"
        );
        let read = read_card(&out, "modern").unwrap();
        assert_eq!(read.socials.len(), 4);
        assert_eq!(read.chats[1].username.as_deref(), Some("@ada:example.org"));

        let mut apple = read_card(APPLE, "apple").unwrap();
        apple.socials.push(social("Discord", "ada l"));
        apple.chats.push(Profile {
            uri: Some("xmpp:ada@example.org".into()),
            ..Profile::default()
        });
        let out = unfold(&patch_card(APPLE, "apple", &apple).unwrap());
        assert!(
            out.contains("X-SOCIALPROFILE;TYPE=Discord;X-USER=ada l:x-apple:ada%20l\r\n"),
            "{out}"
        );
        assert!(out.contains("\r\nIMPP:xmpp:ada@example.org\r\n"), "{out}");
        let read = read_card(&out, "apple").unwrap();
        assert_eq!(read.socials[2].username.as_deref(), Some("ada l"));
        assert_eq!(read.socials[2].uri, None);
    }

    #[test]
    fn separators_in_a_username_survive_both_dialects() {
        for (text, uid) in [(MODERN, "modern"), (APPLE, "apple")] {
            let mut card = read_card(text, uid).unwrap();
            card.socials.push(social("Some; Site", "ada, the countess"));
            card.chats.push(Profile {
                uri: Some("xmpp:ada@example.org".into()),
                ..social("Jabber, old", "ada; l")
            });
            let out = patch_card(text, uid, &card).unwrap();
            let read = read_card(&out, uid).unwrap();
            let last = read.socials.last().unwrap();
            assert_eq!(last.service.as_deref(), Some("Some; Site"), "{out}");
            assert_eq!(last.username.as_deref(), Some("ada, the countess"), "{out}");
            let chat = read.chats.last().unwrap();
            assert_eq!(chat.service.as_deref(), Some("Jabber, old"), "{out}");
            assert_eq!(chat.username.as_deref(), Some("ada; l"), "{out}");
            assert_eq!(chat.uri.as_deref(), Some("xmpp:ada@example.org"), "{out}");
        }
    }

    #[test]
    fn an_entry_needs_a_link_or_a_username_and_a_service() {
        let mut card = read_card(MODERN, "modern").unwrap();
        card.socials.push(Profile {
            username: Some("ada".into()),
            ..Profile::default()
        });
        assert!(matches!(
            patch_card(MODERN, "modern", &card),
            Err(PatchError::Invalid(_))
        ));
        card.socials.pop();
        card.chats.push(Profile {
            service: Some("Signal".into()),
            username: Some("  ".into()),
            ..Profile::default()
        });
        assert!(matches!(
            patch_card(MODERN, "modern", &card),
            Err(PatchError::Invalid(_))
        ));
    }

    #[test]
    fn a_grouped_entry_takes_a_new_value_in_place() {
        let mut card = read_card(APPLE, "apple").unwrap();
        card.chats[0].uri = Some("skype:countess".into());
        card.chats[1].username = Some("qq2".into());
        let out = unfold(&patch_card(APPLE, "apple", &card).unwrap());
        assert!(
            out.contains("item17.IMPP;X-SERVICE-TYPE=Skype;type=pref:skype:countess\r\nitem17.X-ABLabel:Skype\r\n"),
            "{out}"
        );
        assert!(
            out.contains("item25.IMPP;X-SERVICE-TYPE=QQ:x-apple:qq2\r\nitem25.X-ABLabel:QQ\r\n"),
            "{out}"
        );
    }

    #[test]
    fn a_grouped_entry_changed_further_or_removed_goes_with_its_label() {
        let mut card = read_card(APPLE, "apple").unwrap();
        card.chats[0].service = Some("Teams".into());
        card.chats.remove(1);
        let out = unfold(&patch_card(APPLE, "apple", &card).unwrap());
        assert!(!out.contains("item17."), "{out}");
        assert!(!out.contains("item25."), "{out}");
        assert!(
            out.contains("IMPP;X-SERVICE-TYPE=Teams;type=pref:skype:ada\r\n"),
            "{out}"
        );
        assert!(out.contains("item29.X-ABLabel:_$!<Other>!$_\r\n"), "{out}");
        let read = read_card(&out, "apple").unwrap();
        assert_eq!(read.chats.len(), 1);
        assert_eq!(read.chats[0].service.as_deref(), Some("Teams"));
    }

    #[test]
    fn anniversaries_are_written_where_they_were() {
        let mut card = read_card(MODERN, "modern").unwrap();
        card.anniversary = Some(Day::MonthDay(7, 1));
        let out = unfold(&patch_card(MODERN, "modern", &card).unwrap());
        assert!(out.contains("ANNIVERSARY:--0701\r\n"), "{out}");
        card.anniversary = None;
        let out = unfold(&patch_card(&out, "modern", &card).unwrap());
        assert!(!out.contains("ANNIVERSARY"), "{out}");

        let mut apple = read_card(APPLE, "apple").unwrap();
        apple.anniversary = Some(date(2014, 6, 1));
        let out = unfold(&patch_card(APPLE, "apple", &apple).unwrap());
        assert!(
            out.contains(
                "item28.X-ABDATE;type=pref:2014-06-01\r\nitem28.X-ABLabel:_$!<Anniversary>!$_\r\n"
            ),
            "{out}"
        );
        // A year-less day can't go on a line without Apple's left-out year.
        apple.anniversary = Some(Day::MonthDay(6, 1));
        let out = unfold(&patch_card(APPLE, "apple", &apple).unwrap());
        assert!(!out.contains("item28."), "{out}");
        assert!(out.contains("X-ANNIVERSARY:--0601\r\n"), "{out}");
        assert!(out.contains("item29.X-ABDATE:2012-03-12\r\n"), "{out}");
        assert_eq!(
            read_card(&out, "apple").unwrap().anniversary,
            Some(Day::MonthDay(6, 1))
        );
    }

    #[test]
    fn a_new_anniversary_takes_the_cards_dialect() {
        let four = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:a\r\nFN:A\r\nEND:VCARD\r\n";
        let three = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:a\r\nFN:A\r\nEND:VCARD\r\n";
        let card = CardExtras {
            anniversary: Some(date(2013, 3, 12)),
            ..CardExtras::default()
        };
        assert!(
            patch_card(four, "a", &card)
                .unwrap()
                .contains("ANNIVERSARY:20130312\r\n")
        );
        assert!(
            patch_card(three, "a", &card)
                .unwrap()
                .contains("X-ANNIVERSARY:2013-03-12\r\n")
        );
    }

    #[test]
    fn only_the_card_asked_for_is_patched() {
        let two = format!("{MODERN}{}", MODERN.replace("UID:modern", "UID:other"));
        let mut card = read_card(&two, "other").unwrap();
        card.socials.clear();
        let out = unfold(&patch_card(&two, "other", &card).unwrap());
        assert_eq!(read_card(&out, "modern").unwrap().socials.len(), 2);
        assert!(read_card(&out, "other").unwrap().socials.is_empty());
        assert_eq!(read_cards(&out).len(), 2);
        assert_eq!(patch_card(&two, "nobody", &card), Err(PatchError::NoCard));
    }
}
