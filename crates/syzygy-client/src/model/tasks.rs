// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Tasks, read and edited as [`Todo`]s.

use cosmic_pim_core::{ical, model as pim};

use super::Todo;
use super::convert::{apply_todo, todo_from, touch_todo};
use crate::{Client, Error, Item};

impl Client {
    /// The task `uid` in `calendar`.
    pub async fn todo(&self, calendar: &str, uid: &str) -> Result<Todo, Error> {
        let item = self.calendar_item(calendar, uid).await?;
        Ok(todo_from(&find(&item, calendar, uid)?))
    }

    /// Creates a task in `calendar`, as a file of its own, and returns its
    /// new UID.
    pub async fn create_todo(&self, calendar: &str, todo: &Todo) -> Result<String, Error> {
        let mut new = pim::Todo::draft(calendar);
        let blank = todo_from(&new);
        apply_todo(&mut new, &blank, todo);
        let text = ical::todo_to_ics(&new);
        self.put_calendar_item(calendar, &new.uid, &text, None)
            .await?;
        Ok(new.uid)
    }

    /// Edits a task: `edit` gets it as it is now and changes what it will.
    ///
    /// Only the fields `edit` changed are written, over what the file holds
    /// then; everything else in it stays as it was. If someone else changes
    /// the file between the read and the write, it is read again and `edit`
    /// runs again, so it should only set fields, not count on having run
    /// once. An edit that changes nothing writes nothing.
    pub async fn edit_todo(
        &self,
        calendar: &str,
        uid: &str,
        mut edit: impl FnMut(&mut Todo),
    ) -> Result<(), Error> {
        retry!(async {
            let item = self.calendar_item(calendar, uid).await?;
            let mut todo = find(&item, calendar, uid)?;
            let before = todo_from(&todo);
            let mut after = before.clone();
            edit(&mut after);
            if after == before {
                return Ok(());
            }
            apply_todo(&mut todo, &before, &after);
            touch_todo(&mut todo);
            let text = ical::upsert_vtodo(&item.text, &todo);
            self.put_calendar_item(calendar, uid, &text, Some(&item.revision))
                .await?;
            Ok(())
        })
    }

    /// Marks a task done, or reopens it. A task already done, or cancelled,
    /// stays as it is when marked done.
    pub async fn set_todo_done(&self, calendar: &str, uid: &str, done: bool) -> Result<(), Error> {
        self.edit_todo(calendar, uid, |todo| {
            if todo.is_done() != done {
                todo.set_done(done);
            }
        })
        .await
    }

    /// Removes a task. Its file goes too, unless other items share it.
    pub async fn remove_todo(&self, calendar: &str, uid: &str) -> Result<(), Error> {
        retry!(async {
            let item = self.calendar_item(calendar, uid).await?;
            find(&item, calendar, uid)?;
            self.remove_calendar_item(calendar, uid, &item.revision)
                .await
        })
    }
}

/// The task `uid` in a file, as cosmic-pim reads it.
fn find(item: &Item, calendar: &str, uid: &str) -> Result<pim::Todo, Error> {
    ical::parse_todos(&item.text, calendar, "")
        .into_iter()
        .find(|todo| todo.uid == uid)
        .ok_or_else(|| Error::NotFound(format!("no task {uid} in {calendar}")))
}
