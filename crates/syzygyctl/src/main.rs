// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! `syzygyctl`: look at and watch what `syzygyd` serves, from a terminal.

use std::process::ExitCode;

use chrono::{Duration, Local, NaiveDate};
use clap::{Parser, Subcommand, ValueEnum};
use futures_util::StreamExt;
use syzygy_client::{Change, Client, CollectionKind, Error, ItemRef, When};

#[derive(Parser)]
#[command(version, about = "Look at and watch what syzygyd serves")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List calendars and address books.
    Collections,
    /// List occurrences in a range of days, a week from today unless told
    /// otherwise.
    Agenda {
        /// The first day, YYYY-MM-DD.
        #[arg(long)]
        from: Option<NaiveDate>,
        /// The day after the last, YYYY-MM-DD.
        #[arg(long)]
        to: Option<NaiveDate>,
        /// Only these calendars.
        #[arg(short, long = "calendar")]
        calendars: Vec<String>,
    },
    /// List tasks.
    Todos {
        /// Only these calendars.
        #[arg(short, long = "calendar")]
        calendars: Vec<String>,
    },
    /// List contacts, or those matching a search.
    Contacts {
        /// Only contacts whose name, email, phone number, organisation or
        /// category contains this.
        search: Option<String>,
        /// Only these address books.
        #[arg(short, long = "book")]
        books: Vec<String>,
    },
    /// Print the file that holds an item, byte for byte, and its revision to
    /// stderr.
    Item {
        /// Where the item lives.
        kind: Kind,
        /// The calendar or address book.
        collection: String,
        /// The item's UID.
        uid: String,
    },
    /// Write an item from stdin: a whole iCalendar document for a calendar,
    /// vCard text for a book. Prints the new revision.
    Put {
        /// Where the item lives.
        kind: Kind,
        /// The calendar or address book.
        collection: String,
        /// The item's UID.
        uid: String,
        /// The revision the text was edited from; without it, the item is
        /// created.
        #[arg(long)]
        if_revision: Option<String>,
    },
    /// Remove an item.
    Rm {
        /// Where the item lives.
        kind: Kind,
        /// The calendar or address book.
        collection: String,
        /// The item's UID.
        uid: String,
        /// The revision it is removed from, as `item` printed it.
        #[arg(long)]
        if_revision: String,
    },
    /// Create a local calendar or address book. Prints its id.
    NewCollection {
        /// What it holds.
        kind: Kind,
        /// Its name.
        name: String,
        /// Its color, #rrggbb.
        #[arg(long)]
        color: Option<String>,
    },
    /// Print changes as syzygyd announces them, until interrupted.
    Watch,
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Calendar,
    Book,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("syzygyctl: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<(), Error> {
    let client = Client::connect().await?;
    match command {
        Command::Collections => collections(&client).await,
        Command::Agenda {
            from,
            to,
            calendars,
        } => {
            let from = from.unwrap_or_else(|| Local::now().date_naive());
            let to = to.unwrap_or(from + Duration::days(7));
            agenda(&client, from, to, &names(&calendars)).await
        }
        Command::Todos { calendars } => todos(&client, &names(&calendars)).await,
        Command::Contacts { search, books } => {
            contacts(&client, search.as_deref(), &names(&books)).await
        }
        Command::Item {
            kind,
            collection,
            uid,
        } => {
            let item = match kind {
                Kind::Calendar => client.calendar_item(&collection, &uid).await?,
                Kind::Book => client.contact_item(&collection, &uid).await?,
            };
            eprintln!("revision {}", item.revision);
            print!("{}", item.text);
            Ok(())
        }
        Command::Put {
            kind,
            collection,
            uid,
            if_revision,
        } => {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
                .map_err(|error| Error::InvalidArgument(format!("cannot read stdin: {error}")))?;
            let if_revision = if_revision.as_deref();
            let revision = match kind {
                Kind::Calendar => {
                    client
                        .put_calendar_item(&collection, &uid, &text, if_revision)
                        .await?
                }
                Kind::Book => {
                    client
                        .put_contact_item(&collection, &uid, &text, if_revision)
                        .await?
                }
            };
            println!("{revision}");
            Ok(())
        }
        Command::Rm {
            kind,
            collection,
            uid,
            if_revision,
        } => match kind {
            Kind::Calendar => {
                client
                    .remove_calendar_item(&collection, &uid, &if_revision)
                    .await
            }
            Kind::Book => {
                client
                    .remove_contact_item(&collection, &uid, &if_revision)
                    .await
            }
        },
        Command::NewCollection { kind, name, color } => {
            let kind = match kind {
                Kind::Calendar => CollectionKind::Calendar,
                Kind::Book => CollectionKind::AddressBook,
            };
            let id = client
                .create_collection(kind, &name, color.as_deref())
                .await?;
            println!("{id}");
            Ok(())
        }
        Command::Watch => watch(&client).await,
    }
}

async fn collections(client: &Client) -> Result<(), Error> {
    for collection in client.collections().await? {
        let kind = match collection.kind {
            CollectionKind::Calendar => "calendar",
            CollectionKind::AddressBook => "book",
        };
        let read_only = if collection.read_only {
            "\tread-only"
        } else {
            ""
        };
        println!(
            "{kind}\t{}\t{}\t{}{read_only}",
            collection.id, collection.color, collection.name
        );
    }
    Ok(())
}

async fn agenda(
    client: &Client,
    from: NaiveDate,
    to: NaiveDate,
    calendars: &[&str],
) -> Result<(), Error> {
    for occurrence in client.occurrences(from, to, calendars).await? {
        println!(
            "{}\t{}\t{}\t{}\t{}",
            when(&occurrence.start),
            when(&occurrence.end),
            occurrence.calendar,
            occurrence.uid,
            occurrence.summary
        );
    }
    Ok(())
}

async fn todos(client: &Client, calendars: &[&str]) -> Result<(), Error> {
    for todo in client.todos(calendars).await? {
        let due = todo.due.as_ref().map(when).unwrap_or_default();
        println!(
            "{:?}\t{due}\t{}\t{}\t{}",
            todo.status, todo.calendar, todo.uid, todo.summary
        );
    }
    Ok(())
}

async fn contacts(client: &Client, search: Option<&str>, books: &[&str]) -> Result<(), Error> {
    let contacts = match search {
        Some(needle) => client.search_contacts(needle, books).await?,
        None => client.contacts(books).await?,
    };
    for contact in contacts {
        let group = if contact.is_group { "\tgroup" } else { "" };
        println!(
            "{}\t{}\t{}\t{}{group}",
            contact.book,
            contact.uid,
            contact.display_name,
            contact.emails.join(", ")
        );
    }
    Ok(())
}

async fn watch(client: &Client) -> Result<(), Error> {
    let mut changes = client.changes().await?;
    while let Some(change) = changes.next().await {
        match change {
            Change::Collections => println!("collections changed"),
            Change::Timezone(zone) => println!("timezone {zone}"),
            Change::Items {
                collection,
                added,
                modified,
                removed,
                ..
            } => {
                for (verb, items) in [
                    ("added", added),
                    ("modified", modified),
                    ("removed", removed),
                ] {
                    for ItemRef { kind, uid } in items {
                        println!("{collection}\t{verb}\t{kind:?}\t{uid}");
                    }
                }
            }
        }
    }
    Ok(())
}

fn names(ids: &[String]) -> Vec<&str> {
    ids.iter().map(String::as_str).collect()
}

fn when(when: &When) -> String {
    match when {
        When::Date(date) => date.to_string(),
        When::Zoned(moment) => moment.to_rfc3339(),
        When::Floating(naive) => naive.to_string(),
    }
}
