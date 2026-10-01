// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Content lines, which vCard (RFC 6350 §3.3) and iCalendar (RFC 5545 §3.1)
//! spell alike: `[group "."] name *(";" param) ":" value`.
//!
//! cosmic-pim's patcher splits a document into lines and finds a line's
//! name, parameters and value. This reads the parameters and values the way
//! the properties here need them.

use std::fmt::Write as _;

use chrono::{Datelike, NaiveDate};
use cosmic_pim_core::patch::{ContentLine, logical_lines};

/// One parameter of a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Param {
    /// Uppercased, to compare with.
    pub name: String,
    /// The values, unquoted and split on the commas between them.
    pub values: Vec<String>,
    /// As the line wrote it, `x-user=ada` without the leading `;`, to write
    /// back unchanged.
    pub text: String,
}

impl Param {
    /// The name as the line spelled it.
    pub fn spelled(&self) -> &str {
        self.text.split('=').next().unwrap_or_default()
    }
}

/// The parameters of a line's parameter section (`;TYPE=home;LABEL="a,b"`).
///
/// A parameter without `=` is vCard 3.0's bare type (`TEL;HOME:`), and reads
/// as a `TYPE`.
pub(crate) fn params(section: &str) -> Vec<Param> {
    split_unquoted(section, ';')
        .into_iter()
        .filter(|piece| !piece.is_empty())
        .map(|piece| match piece.split_once('=') {
            Some((name, value)) => Param {
                name: name.trim().to_ascii_uppercase(),
                values: split_unquoted(value, ',')
                    .into_iter()
                    .map(|value| decode_param(value.trim().trim_matches('"')))
                    .collect(),
                text: piece.to_owned(),
            },
            None => Param {
                name: "TYPE".to_owned(),
                values: vec![piece.trim().to_owned()],
                text: piece.to_owned(),
            },
        })
        .collect()
}

/// The first value of the first parameter named any of `names`.
pub(crate) fn first<'a>(params: &'a [Param], names: &[&str]) -> Option<(&'a Param, &'a str)> {
    params
        .iter()
        .find(|param| names.contains(&param.name.as_str()))
        .and_then(|param| Some((param, param.values.first()?.as_str())))
}

/// `text` split on every `separator` outside double quotes.
fn split_unquoted(text: &str, separator: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut quoted = false;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            c if c == separator && !quoted => {
                out.push(&text[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// A parameter value with RFC 6868's caret escapes undone.
fn decode_param(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '^' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some('\'') => out.push('"'),
            Some('^') | None => out.push('^'),
            Some(other) => {
                out.push('^');
                out.push(other);
            }
        }
    }
    out
}

/// `NAME=value`, the value quoted when it holds a character that would end
/// it otherwise, as cosmic-pim writes parameters.
pub(crate) fn param_text(name: &str, value: &str) -> String {
    let value: String = value
        .chars()
        .filter(|&c| c != '"')
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    if value.contains([',', ';', ':']) {
        format!("{name}=\"{value}\"")
    } else {
        format!("{name}={value}")
    }
}

/// A TEXT value with its escapes undone: `\,`, `\;`, `\\` and `\n`.
pub(crate) fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// A TEXT list split on its unescaped commas, each item unescaped.
pub(crate) fn unescape_list(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut escaped = false;
    for (i, c) in value.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            ',' => {
                out.push(unescape(&value[start..i]));
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(unescape(&value[start..]));
    out.retain(|item| !item.trim().is_empty());
    out
}

/// TEXT escaping, cosmic-pim's own.
pub(crate) fn escape(value: &str) -> String {
    cosmic_pim_core::ical::escape_text(value)
}

/// The one line of an unfolded line's text.
pub(crate) fn one(unfolded: &str) -> Option<ContentLine<'_>> {
    logical_lines(unfolded).into_iter().next()
}

/// `text` percent-encoded for the path of a URI: everything but letters,
/// digits and `-._~@`.
pub(crate) fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~@".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// `text` with its percent escapes undone.
pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = text
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A date that comes back every year: a whole date, or a month and day for
/// one whose year isn't given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Day {
    /// A whole date.
    Date(NaiveDate),
    /// A month, 1 to 12, and a day, 1 to 31.
    MonthDay(u32, u32),
}

impl Day {
    /// The month and day.
    #[must_use]
    pub fn month_day(self) -> (u32, u32) {
        match self {
            Self::Date(date) => (date.month(), date.day()),
            Self::MonthDay(month, day) => (month, day),
        }
    }

    /// The year, when it is given.
    #[must_use]
    pub fn year(self) -> Option<i32> {
        match self {
            Self::Date(date) => Some(date.year()),
            Self::MonthDay(..) => None,
        }
    }

    /// The day this falls on in `year`. 29 February falls on 28 February in
    /// a common year, as cosmic-pim celebrates birthdays.
    #[must_use]
    pub fn in_year(self, year: i32) -> Option<NaiveDate> {
        let (month, day) = self.month_day();
        NaiveDate::from_ymd_opt(year, month, day).or_else(|| {
            (month == 2 && day == 29)
                .then(|| NaiveDate::from_ymd_opt(year, 2, 28))
                .flatten()
        })
    }
}

/// A date value: `19960415`, `1996-04-15`, `--0415` or `--04-15`, with any
/// time after a `T` ignored. `None` for anything else, such as free text.
pub(crate) fn day(value: &str) -> Option<Day> {
    let value = value.trim();
    let date = value.split(['T', 't']).next().unwrap_or_default();
    if let Some(month_day) = date.strip_prefix("--") {
        let digits: String = month_day.chars().filter(|c| *c != '-').collect();
        if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let month = digits[..2].parse().ok()?;
        let day = digits[2..].parse().ok()?;
        // Checked against a leap year, so 29 February stands.
        NaiveDate::from_ymd_opt(2000, month, day)?;
        return Some(Day::MonthDay(month, day));
    }
    let digits: String = date.chars().filter(|c| *c != '-').collect();
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    NaiveDate::parse_from_str(&digits, "%Y%m%d")
        .ok()
        .map(Day::Date)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_read_quoted_listed_bare_and_caret_escaped() {
        let params = params(r#";TYPE=work,voice;LABEL="Ada, Countess";HOME;x-user=a^'b^'"#);
        assert_eq!(params[0].name, "TYPE");
        assert_eq!(params[0].values, ["work", "voice"]);
        assert_eq!(params[1].values, ["Ada, Countess"]);
        assert_eq!(params[2].name, "TYPE");
        assert_eq!(params[2].values, ["HOME"]);
        assert_eq!(params[3].name, "X-USER");
        assert_eq!(params[3].spelled(), "x-user");
        assert_eq!(params[3].values, ["a\"b\""]);
        assert_eq!(params[3].text, "x-user=a^'b^'");
    }

    #[test]
    fn a_parameter_value_with_a_separator_is_quoted() {
        assert_eq!(param_text("LABEL", "Join, now"), "LABEL=\"Join, now\"");
        assert_eq!(param_text("USERNAME", "ada"), "USERNAME=ada");
    }

    #[test]
    fn text_lists_split_on_unescaped_commas_only() {
        assert_eq!(
            unescape_list(r"friends\, close,work,,"),
            ["friends, close", "work"]
        );
    }

    #[test]
    fn percent_encoding_round_trips() {
        let encoded = percent_encode("custom social user");
        assert_eq!(encoded, "custom%20social%20user");
        assert_eq!(percent_decode(&encoded), "custom social user");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn days_read_in_every_spelling() {
        let date = Day::Date(NaiveDate::from_ymd_opt(1996, 4, 15).unwrap());
        assert_eq!(day("19960415"), Some(date));
        assert_eq!(day("1996-04-15"), Some(date));
        assert_eq!(day("19960415T120000Z"), Some(date));
        assert_eq!(day("--0415"), Some(Day::MonthDay(4, 15)));
        assert_eq!(day("--04-15"), Some(Day::MonthDay(4, 15)));
        assert_eq!(day("--0229"), Some(Day::MonthDay(2, 29)));
        assert_eq!(day("--0230"), None);
        assert_eq!(day("circa 1800"), None);
    }

    #[test]
    fn a_leap_day_falls_on_the_28th_in_a_common_year() {
        let leap = Day::MonthDay(2, 29);
        assert_eq!(leap.in_year(2027), NaiveDate::from_ymd_opt(2027, 2, 28));
        assert_eq!(leap.in_year(2028), NaiveDate::from_ymd_opt(2028, 2, 29));
    }
}
