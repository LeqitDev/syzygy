// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! pop-launcher plugins for the COSMIC launcher, over what `syzygyd` serves.
//!
//! One binary answers three plugins, told apart by the query's first word,
//! which pop-launcher passes on whole:
//!
//! - `agenda` lists the coming week's events, or with more words, the events
//!   of the last month and next half year that match them. Choosing one
//!   opens the desktop's calendar app.
//! - `todo` lists open tasks, those matching the words if there are any.
//!   Choosing one marks it done.
//! - `who` finds contacts. Choosing one writes them an email, or calls them
//!   if there is no address; the context menu offers both.
//!
//! Everything goes through the bus, so the plugin needs no access to the
//! files or the keyring. The protocol is pop-launcher's: one JSON message
//! per line, in on stdin and out on stdout. Only the few messages used here
//! are modelled, as Slate's plugin does, rather than taking in the
//! `pop-launcher` crate and its dependencies for them.

use std::path::PathBuf;

use chrono::{Duration, Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use syzygy_client::{Client, ContactSummary, Error, ItemModel, Occurrence, Todo, TodoStatus, When};

/// Results shown for one query.
const MAX_RESULTS: usize = 12;

/// How far back and ahead a searched agenda looks, as Slate's plugin does:
/// wide enough for "that thing next month", narrow enough that one letter
/// does not expand years of recurrences.
const PAST_DAYS: i64 = 30;
const FUTURE_DAYS: i64 = 180;

/// How far ahead the agenda looks with nothing searched for.
const WEEK: i64 = 7;

/// A message from pop-launcher.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub enum Request {
    /// The result was chosen.
    Activate(u32),
    /// One of a result's context options was chosen.
    ActivateContext {
        /// The result.
        id: u32,
        /// The option.
        context: u32,
    },
    /// Tab completion on a result.
    Complete(u32),
    /// A result's context options are wanted.
    Context(u32),
    /// The service is ending.
    Exit,
    /// The launcher closed.
    Close,
    /// Stop searching.
    Interrupt,
    /// A result is to be closed.
    Quit(u32),
    /// The query changed.
    Search(String),
}

/// A message to pop-launcher.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Response {
    /// A result.
    Append(SearchResult),
    /// Close the launcher.
    Close,
    /// A result's context options.
    Context {
        /// The result.
        id: u32,
        /// Its options.
        options: Vec<ContextOption>,
    },
    /// Launch this desktop entry.
    DesktopEntry {
        /// Its file.
        path: PathBuf,
        /// Which GPU to prefer.
        gpu_preference: GpuPreference,
    },
    /// This query's results are all in.
    Finished,
}

/// One result, as pop-launcher shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SearchResult {
    /// The plugin's own number for it.
    pub id: u32,
    /// The title.
    pub name: String,
    /// The line under it.
    pub description: String,
    /// More words to match.
    pub keywords: Option<Vec<String>>,
    /// Its icon.
    pub icon: Option<Icon>,
    /// Unused here.
    pub exec: Option<String>,
    /// Unused here.
    pub window: Option<(u32, u32)>,
}

/// An icon, by name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Icon {
    /// A themed icon's name.
    Name(String),
}

/// A context option.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContextOption {
    /// Its number.
    pub id: u32,
    /// What it says.
    pub name: String,
}

/// Which GPU a launched program should prefer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum GpuPreference {
    /// Whatever the system picks.
    Default,
}

/// Something to do outside the protocol after answering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Open a URI with the desktop's handler for it: `mailto:` or `tel:`.
    Open(String),
    /// Launch the desktop's calendar app.
    CalendarApp,
}

/// What a request comes to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reply {
    /// Messages to send, in order.
    pub responses: Vec<Response>,
    /// What to do besides.
    pub effect: Option<Effect>,
}

/// One shown result.
#[derive(Clone, Debug)]
enum Hit {
    Event(Occurrence),
    Todo(Todo),
    Contact(ContactSummary),
}

/// The plugin, over a connection to `syzygyd`.
pub struct Plugin {
    client: Client,
    today: Option<NaiveDate>,
    hits: Vec<Hit>,
}

impl Plugin {
    /// A plugin asking `client`.
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client,
            today: None,
            hits: Vec::new(),
        }
    }

    /// The same, with "today" fixed, for tests.
    #[must_use]
    pub fn on(mut self, today: NaiveDate) -> Self {
        self.today = Some(today);
        self
    }

    /// Answers one request.
    pub async fn handle(&mut self, request: Request) -> Reply {
        match request {
            Request::Search(query) => self.search(&query).await,
            Request::Activate(id) => self.activate(id).await,
            Request::Context(id) => self.context(id),
            Request::ActivateContext { id, context } => self.activate_context(id, context).await,
            _ => Reply::default(),
        }
    }

    async fn search(&mut self, query: &str) -> Reply {
        self.hits.clear();
        let (mode, needle) = query
            .trim_start()
            .split_once(' ')
            .unwrap_or((query.trim(), ""));
        let needle = needle.trim().to_lowercase();
        let found = match mode {
            "agenda" => self.agenda(&needle).await,
            "todo" => self.todos(&needle).await,
            "who" => self.contacts(&needle).await,
            _ => Ok(Vec::new()),
        };
        match found {
            Ok(hits) => self.hits = hits,
            Err(error) => tracing::warn!(%error, "cannot search"),
        }

        let mut responses: Vec<Response> = self
            .hits
            .iter()
            .zip(0..)
            .map(|(hit, id)| Response::Append(result(id, hit)))
            .collect();
        responses.push(Response::Finished);
        Reply {
            responses,
            effect: None,
        }
    }

    async fn agenda(&self, needle: &str) -> Result<Vec<Hit>, Error> {
        let today = self.today.unwrap_or_else(|| Local::now().date_naive());
        let (from, to) = if needle.is_empty() {
            (today, today + Duration::days(WEEK))
        } else {
            (
                today - Duration::days(PAST_DAYS),
                today + Duration::days(FUTURE_DAYS),
            )
        };
        let occurrences = self.client.occurrences(from, to, &[]).await?;
        Ok(occurrences
            .into_iter()
            .filter(|o| {
                needle.is_empty()
                    || o.summary.to_lowercase().contains(needle)
                    || o.location
                        .as_deref()
                        .is_some_and(|l| l.to_lowercase().contains(needle))
            })
            .take(MAX_RESULTS)
            .map(Hit::Event)
            .collect())
    }

    async fn todos(&self, needle: &str) -> Result<Vec<Hit>, Error> {
        let todos = self.client.todos(&[]).await?;
        Ok(todos
            .into_iter()
            .filter(|t| matches!(t.status, TodoStatus::NeedsAction | TodoStatus::InProcess))
            .filter(|t| {
                needle.is_empty()
                    || t.summary.to_lowercase().contains(needle)
                    || t.categories
                        .iter()
                        .any(|c| c.to_lowercase().contains(needle))
            })
            .take(MAX_RESULTS)
            .map(Hit::Todo)
            .collect())
    }

    async fn contacts(&self, needle: &str) -> Result<Vec<Hit>, Error> {
        let contacts = if needle.is_empty() {
            self.client.contacts(&[]).await?
        } else {
            self.client.search_contacts(needle, &[]).await?
        };
        Ok(contacts
            .into_iter()
            .filter(|c| !c.is_group)
            .take(MAX_RESULTS)
            .map(Hit::Contact)
            .collect())
    }

    async fn activate(&mut self, id: u32) -> Reply {
        let Some(hit) = self.hit(id).cloned() else {
            return Reply::default();
        };
        match hit {
            Hit::Event(_) => Reply {
                responses: Vec::new(),
                effect: Some(Effect::CalendarApp),
            },
            Hit::Todo(todo) => {
                if let Err(error) = self.mark_done(&todo).await {
                    tracing::warn!(%error, uid = todo.uid, "cannot mark a task done");
                }
                closing(None)
            }
            Hit::Contact(contact) => match reach(&contact).into_iter().next() {
                Some((_, uri)) => closing(Some(Effect::Open(uri))),
                None => Reply::default(),
            },
        }
    }

    fn context(&self, id: u32) -> Reply {
        let options = match self.hit(id) {
            Some(Hit::Contact(contact)) => reach(contact)
                .into_iter()
                .zip(0..)
                .map(|((label, _), id)| ContextOption {
                    id,
                    name: label.to_owned(),
                })
                .collect(),
            Some(Hit::Todo(_)) => vec![ContextOption {
                id: 0,
                name: "Mark done".to_owned(),
            }],
            _ => Vec::new(),
        };
        Reply {
            responses: vec![Response::Context { id, options }],
            effect: None,
        }
    }

    async fn activate_context(&mut self, id: u32, context: u32) -> Reply {
        match self.hit(id) {
            Some(Hit::Contact(contact)) => {
                let uri = usize::try_from(context)
                    .ok()
                    .and_then(|index| reach(contact).into_iter().nth(index))
                    .map(|(_, uri)| uri);
                match uri {
                    Some(uri) => closing(Some(Effect::Open(uri))),
                    None => Reply::default(),
                }
            }
            // A task's one option is what choosing it does.
            Some(Hit::Todo(_)) => self.activate(id).await,
            _ => Reply::default(),
        }
    }

    /// Marks a task done through cosmic-pim's patcher, which changes the
    /// status lines and leaves the rest of the file as it was.
    async fn mark_done(&self, todo: &Todo) -> Result<(), Error> {
        let item = self.client.calendar_item(&todo.calendar, &todo.uid).await?;
        let mut model = item
            .todo(&todo.calendar, &todo.uid)
            .ok_or_else(|| Error::NotFound(format!("no task {} in its file", todo.uid)))?;
        model.status = cosmic_pim_core::model::TodoStatus::Completed;
        model.completed = Some(Utc::now());
        model.percent_complete = 100;
        let text = item.with_todo(&model);
        self.client
            .put_calendar_item(&todo.calendar, &todo.uid, &text, Some(&item.revision))
            .await?;
        Ok(())
    }

    fn hit(&self, id: u32) -> Option<&Hit> {
        usize::try_from(id)
            .ok()
            .and_then(|index| self.hits.get(index))
    }
}

fn closing(effect: Option<Effect>) -> Reply {
    Reply {
        responses: vec![Response::Close],
        effect,
    }
}

/// How a contact can be reached, in the order offered: email, then phone.
fn reach(contact: &ContactSummary) -> Vec<(&'static str, String)> {
    let email = contact
        .emails
        .first()
        .map(|address| ("Write an email", format!("mailto:{address}")));
    let phone = contact.phones.first().map(|number| {
        let number: String = number
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '+')
            .collect();
        ("Call", format!("tel:{number}"))
    });
    email.into_iter().chain(phone).collect()
}

fn result(id: u32, hit: &Hit) -> SearchResult {
    let (name, description, icon) = match hit {
        Hit::Event(occurrence) => {
            let when = when(&occurrence.start);
            let description = match &occurrence.location {
                Some(location) => format!("{when} · {location}"),
                None => when,
            };
            (occurrence.summary.clone(), description, "x-office-calendar")
        }
        Hit::Todo(todo) => {
            let description = todo
                .due
                .as_ref()
                .map(|due| format!("Due {}", when(due)))
                .unwrap_or_default();
            (todo.summary.clone(), description, "task-due")
        }
        Hit::Contact(contact) => {
            let description = contact
                .emails
                .first()
                .or(contact.phones.first())
                .cloned()
                .unwrap_or_default();
            (
                contact.display_name.clone(),
                description,
                "x-office-address-book",
            )
        }
    };
    SearchResult {
        id,
        name,
        description,
        keywords: None,
        icon: Some(Icon::Name(icon.to_owned())),
        exec: None,
        window: None,
    }
}

/// A time as the launcher line shows it, in the local zone.
fn when(when: &When) -> String {
    match when {
        When::Date(day) => day.format("%a %-d %b %Y").to_string(),
        When::Zoned(moment) => moment
            .with_timezone(&Local)
            .format("%a %-d %b %Y, %H:%M")
            .to_string(),
        When::Floating(naive) => naive.format("%a %-d %b %Y, %H:%M").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_parse_as_pop_launcher_sends_them() {
        let parse = |text: &str| serde_json::from_str::<Request>(text).unwrap();
        assert_eq!(
            parse(r#"{"Search":"todo water"}"#),
            Request::Search("todo water".into())
        );
        assert_eq!(parse(r#"{"Activate":2}"#), Request::Activate(2));
        assert_eq!(
            parse(r#"{"ActivateContext":{"id":1,"context":0}}"#),
            Request::ActivateContext { id: 1, context: 0 }
        );
        assert_eq!(parse(r#""Exit""#), Request::Exit);
        assert_eq!(parse(r#""Interrupt""#), Request::Interrupt);
    }

    #[test]
    fn responses_are_written_as_pop_launcher_reads_them() {
        let append = Response::Append(SearchResult {
            id: 0,
            name: "Standup".into(),
            description: "Mon 12 Oct 2026, 09:00".into(),
            keywords: None,
            icon: Some(Icon::Name("x-office-calendar".into())),
            exec: None,
            window: None,
        });
        assert_eq!(
            serde_json::to_string(&append).unwrap(),
            r#"{"Append":{"id":0,"name":"Standup","description":"Mon 12 Oct 2026, 09:00","keywords":null,"icon":{"Name":"x-office-calendar"},"exec":null,"window":null}}"#
        );
        assert_eq!(
            serde_json::to_string(&Response::Finished).unwrap(),
            r#""Finished""#
        );
        assert_eq!(
            serde_json::to_string(&Response::Close).unwrap(),
            r#""Close""#
        );
        let launch = Response::DesktopEntry {
            path: "/usr/share/applications/cal.desktop".into(),
            gpu_preference: GpuPreference::Default,
        };
        assert_eq!(
            serde_json::to_string(&launch).unwrap(),
            r#"{"DesktopEntry":{"path":"/usr/share/applications/cal.desktop","gpu_preference":"Default"}}"#
        );
    }

    #[test]
    fn contacts_are_reached_by_email_first_then_phone() {
        let contact = ContactSummary {
            book: "b".into(),
            uid: "u".into(),
            display_name: "Grace".into(),
            organisation: String::new(),
            emails: vec!["grace@navy.example".into()],
            phones: vec!["+1 (555) 123-4567".into()],
            is_group: false,
            revision: String::new(),
        };
        assert_eq!(
            reach(&contact),
            [
                ("Write an email", "mailto:grace@navy.example".to_owned()),
                ("Call", "tel:+15551234567".to_owned()),
            ]
        );
    }
}
