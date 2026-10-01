// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! `syzygyctl`: look at and watch what `syzygyd` serves, from a terminal.

use std::process::ExitCode;

use chrono::{Duration, Local, NaiveDate};
use clap::{Parser, Subcommand, ValueEnum};
use futures_util::StreamExt;
use syzygy_client::{
    AccountStatus, Change, Client, CollectionKind, DateKind, Error, ItemRef, When,
};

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
        /// Only contacts whose name, email, phone number, organisation,
        /// category, or social or chat username or address contains this.
        search: Option<String>,
        /// Only these address books.
        #[arg(short, long = "book")]
        books: Vec<String>,
    },
    /// List birthdays and anniversaries, by default for the next 30 days.
    Dates {
        /// The first day, YYYY-MM-DD.
        #[arg(long)]
        from: Option<NaiveDate>,
        /// The day after the last, YYYY-MM-DD.
        #[arg(long)]
        to: Option<NaiveDate>,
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
    /// Delete a local collection, or unsubscribe from a feed.
    RmCollection {
        /// What it holds.
        kind: Kind,
        /// Its id.
        id: String,
    },
    /// Subscribe to an ICS feed as a read-only calendar. Prints its id.
    Subscribe {
        /// Its name.
        name: String,
        /// Where the feed is: https, http or webcal.
        url: String,
        /// Its color, #rrggbb.
        #[arg(long)]
        color: Option<String>,
    },
    /// List accounts.
    Accounts,
    /// List the services an account can be made for.
    Providers,
    /// Add an account that signs in with a password, read from the first
    /// line of stdin. Prints its id.
    AddAccount {
        /// The user name to sign in with.
        username: String,
        /// A provider from `providers`, which knows the server.
        #[arg(long, conflicts_with = "url")]
        provider: Option<String>,
        /// The server, for an account without a provider.
        #[arg(long, required_unless_present = "provider")]
        url: Option<String>,
        /// The name to show.
        #[arg(long)]
        name: Option<String>,
    },
    /// Remove an account.
    RmAccount {
        /// Its id.
        id: String,
        /// Keep its collections as local ones instead of deleting them.
        #[arg(long)]
        keep_copies: bool,
    },
    /// Sync one account, or all, and print how it went.
    Sync {
        /// The account; all enabled ones without it.
        account: Option<String>,
    },
    /// List conflicts waiting for a decision.
    Conflicts,
    /// Settle a conflict.
    Resolve {
        /// Where it is.
        kind: Kind,
        /// The collection.
        collection: String,
        /// The resource on the server, as `conflicts` printed it.
        href: String,
        /// Which side wins.
        #[arg(value_enum)]
        side: Side,
    },
    /// List the reminders due in the next hours.
    Reminders {
        /// How far ahead to look.
        #[arg(long, default_value_t = 24)]
        hours: u32,
    },
    /// Put a reminder off.
    Snooze {
        /// Its id, as `reminders` printed it.
        id: String,
        /// For how many minutes.
        #[arg(default_value_t = 10)]
        minutes: u64,
    },
    /// Have a reminder not go off again.
    Dismiss {
        /// Its id, as `reminders` printed it.
        id: String,
    },
    /// Print changes as syzygyd announces them, until interrupted.
    Watch,
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Calendar,
    Book,
}

impl From<Kind> for CollectionKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Calendar => CollectionKind::Calendar,
            Kind::Book => CollectionKind::AddressBook,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Side {
    /// Keep this device's side.
    Local,
    /// Take the server's side.
    Remote,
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
        Command::Dates { from, to, books } => {
            let from = from.unwrap_or_else(|| Local::now().date_naive());
            let to = to.unwrap_or(from + Duration::days(30));
            dates(&client, from, to, &names(&books)).await
        }
        Command::Item {
            kind,
            collection,
            uid,
        } => item(&client, kind, &collection, &uid).await,
        Command::Put {
            kind,
            collection,
            uid,
            if_revision,
        } => put(&client, kind, &collection, &uid, if_revision.as_deref()).await,
        Command::Rm {
            kind,
            collection,
            uid,
            if_revision,
        } => rm(&client, kind, &collection, &uid, &if_revision).await,
        Command::NewCollection { kind, name, color } => {
            let kind = kind.into();
            let id = client
                .create_collection(kind, &name, color.as_deref())
                .await?;
            println!("{id}");
            Ok(())
        }
        Command::RmCollection { kind, id } => client.delete_collection(kind.into(), &id).await,
        Command::Subscribe { name, url, color } => {
            println!("{}", client.subscribe(&name, &url, color.as_deref()).await?);
            Ok(())
        }
        Command::Accounts => accounts(&client).await,
        Command::Providers => providers(&client).await,
        Command::AddAccount {
            username,
            provider,
            url,
            name,
        } => {
            let account = NewAccount {
                provider: provider.as_deref(),
                url: url.as_deref(),
                name: name.as_deref(),
                username: &username,
            };
            add_account(&client, account).await
        }
        Command::RmAccount { id, keep_copies } => client.remove_account(&id, keep_copies).await,
        Command::Sync { account } => {
            for status in client.sync(account.as_deref()).await? {
                print_status(&status);
            }
            Ok(())
        }
        Command::Conflicts => conflicts(&client).await,
        Command::Resolve {
            kind,
            collection,
            href,
            side,
        } => match side {
            Side::Local => {
                client
                    .keep_local(kind.into(), &collection, &href, None)
                    .await
            }
            Side::Remote => client.take_remote(kind.into(), &collection, &href).await,
        },
        Command::Reminders { hours } => reminders(&client, hours).await,
        Command::Snooze { id, minutes } => {
            let by = std::time::Duration::from_secs(minutes.saturating_mul(60));
            client.snooze_reminder(&id, by).await
        }
        Command::Dismiss { id } => client.dismiss_reminder(&id).await,
        Command::Watch => watch(&client).await,
    }
}

async fn item(client: &Client, kind: Kind, collection: &str, uid: &str) -> Result<(), Error> {
    let item = match kind {
        Kind::Calendar => client.calendar_item(collection, uid).await?,
        Kind::Book => client.contact_item(collection, uid).await?,
    };
    eprintln!("revision {}", item.revision);
    print!("{}", item.text);
    Ok(())
}

async fn put(
    client: &Client,
    kind: Kind,
    collection: &str,
    uid: &str,
    if_revision: Option<&str>,
) -> Result<(), Error> {
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
        .map_err(|error| Error::InvalidArgument(format!("cannot read stdin: {error}")))?;
    let revision = match kind {
        Kind::Calendar => {
            client
                .put_calendar_item(collection, uid, &text, if_revision)
                .await?
        }
        Kind::Book => {
            client
                .put_contact_item(collection, uid, &text, if_revision)
                .await?
        }
    };
    println!("{revision}");
    Ok(())
}

async fn rm(
    client: &Client,
    kind: Kind,
    collection: &str,
    uid: &str,
    if_revision: &str,
) -> Result<(), Error> {
    match kind {
        Kind::Calendar => {
            client
                .remove_calendar_item(collection, uid, if_revision)
                .await
        }
        Kind::Book => {
            client
                .remove_contact_item(collection, uid, if_revision)
                .await
        }
    }
}

async fn reminders(client: &Client, hours: u32) -> Result<(), Error> {
    for reminder in client.upcoming_reminders(hours).await? {
        println!(
            "{}\t{}\t{}",
            reminder.fires_at, reminder.id, reminder.summary
        );
    }
    Ok(())
}

async fn accounts(client: &Client) -> Result<(), Error> {
    for account in client.accounts().await? {
        let enabled = if account.enabled { "" } else { "\tdisabled" };
        println!(
            "{}\t{}\t{}\t{}{enabled}",
            account.id, account.display_name, account.username, account.url
        );
    }
    Ok(())
}

async fn providers(client: &Client) -> Result<(), Error> {
    for provider in client.providers().await? {
        let usable = if provider.usable {
            ""
        } else {
            "\tnot usable here"
        };
        println!(
            "{}\t{:?}\t{}{usable}",
            provider.id, provider.auth, provider.name
        );
    }
    Ok(())
}

/// What `add-account` was told.
struct NewAccount<'a> {
    provider: Option<&'a str>,
    url: Option<&'a str>,
    name: Option<&'a str>,
    username: &'a str,
}

async fn add_account(client: &Client, account: NewAccount<'_>) -> Result<(), Error> {
    let mut password = String::new();
    std::io::stdin()
        .read_line(&mut password)
        .map_err(|error| Error::InvalidArgument(format!("cannot read stdin: {error}")))?;
    let password = password.trim_end_matches(['\r', '\n']);
    let id = client
        .add_password_account(
            account.provider,
            account.url,
            account.name,
            account.username,
            password,
        )
        .await?;
    println!("{id}");
    Ok(())
}

async fn conflicts(client: &Client) -> Result<(), Error> {
    for conflict in client.conflicts().await? {
        println!(
            "{:?}\t{}\t{}\t{:?}",
            conflict.kind, conflict.collection, conflict.href, conflict.conflict
        );
    }
    Ok(())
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

async fn dates(
    client: &Client,
    from: NaiveDate,
    to: NaiveDate,
    books: &[&str],
) -> Result<(), Error> {
    for date in client.dates(from, to, books).await? {
        let kind = match date.kind {
            DateKind::Birthday => "birthday",
            DateKind::Anniversary => "anniversary",
        };
        let years = date
            .years
            .map(|years| years.to_string())
            .unwrap_or_default();
        println!(
            "{}\t{kind}\t{years}\t{}\t{}\t{}",
            date.date, date.book, date.uid, date.display_name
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
            Change::Accounts => println!("accounts changed"),
            Change::Synced(statuses) => {
                for status in &statuses {
                    print_status(status);
                }
            }
            Change::SyncOwner(owner) => println!("sync owner {owner}"),
            Change::ReminderFired(reminder) => {
                println!("reminder {}\t{}", reminder.id, reminder.summary);
            }
            Change::ReminderActivated(reminder) => {
                println!("reminder clicked {}\t{}", reminder.id, reminder.summary);
            }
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

fn print_status(status: &AccountStatus) {
    let problem = [&status.error, &status.contacts_error]
        .into_iter()
        .find(|text| !text.is_empty())
        .map(|text| format!("\t{text}"))
        .unwrap_or_default();
    println!(
        "{}\t{}\tfetched {} deleted {} pushed {} failed {} conflicts {} held {}{problem}",
        status.account,
        status.last_sync,
        status.fetched,
        status.deleted,
        status.pushed,
        status.failed,
        status.conflicts,
        status.held,
    );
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
