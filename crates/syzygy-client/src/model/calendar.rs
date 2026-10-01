// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Events, and the occurrences of a series, read and edited as [`Event`]s.

use chrono::{DateTime, NaiveDateTime, Utc};
use cosmic_pim_core::{ical, model as pim};

use super::convert::{
    apply_event, event_extras, event_from, own_frame, series_repeat, time_from, time_to,
    touch_event,
};
use super::{Event, Repeat, Scope, Time, Tz};
use crate::{Client, Error, Item, Occurrence};

impl Client {
    /// The event `uid` in `calendar`: a one-off, or a whole series as its
    /// first occurrence and its rule give it.
    pub async fn event(&self, calendar: &str, uid: &str) -> Result<Event, Error> {
        let item = self.calendar_item(calendar, uid).await?;
        let file = File::read(&item, calendar, uid)?;
        Ok(event_from(&file.master, series_repeat(&file.master)))
    }

    /// What `occurrence` shows when opened: for one instance of a series,
    /// that instance with any edit made to it alone, and the series' rule.
    pub async fn event_at(&self, occurrence: &Occurrence) -> Result<Event, Error> {
        let item = self
            .calendar_item(&occurrence.calendar, &occurrence.uid)
            .await?;
        let file = File::read(&item, &occurrence.calendar, &occurrence.uid)?;
        let Some(instant) = occurrence.recurrence_id else {
            return Ok(event_from(&file.master, series_repeat(&file.master)));
        };
        let local = self.local_timezone().await?;
        Ok(event_from(
            &file.instance(instant, local),
            series_repeat(&file.master),
        ))
    }

    /// Creates an event in `calendar`, as a file of its own, and returns its
    /// new UID.
    pub async fn create_event(&self, calendar: &str, event: &Event) -> Result<String, Error> {
        let mut new = pim::Event::draft(calendar, NaiveDateTime::default(), chrono_tz::UTC);
        let blank = event_from(&new, Repeat::Never);
        apply_event(&mut new, &blank, event);
        let text = ical::to_ics(&new);
        let text = with_extras(&text, calendar, &new.uid, None, &blank, event)?;
        self.put_calendar_item(calendar, &new.uid, &text, None)
            .await?;
        Ok(new.uid)
    }

    /// Edits an event, or a whole series: `edit` gets it as [`Self::event`]
    /// gives it and changes what it will.
    ///
    /// As with [`Self::edit_todo`], only what `edit` changed is written, and
    /// it runs again if someone else changed the file in between. Moving a
    /// series moves its exclusions and the instances edited alone with it,
    /// so each still names an instance the series has.
    pub async fn edit_event(
        &self,
        calendar: &str,
        uid: &str,
        mut edit: impl FnMut(&mut Event),
    ) -> Result<(), Error> {
        retry!(async {
            let item = self.calendar_item(calendar, uid).await?;
            let file = File::read(&item, calendar, uid)?;
            let before = event_from(&file.master, series_repeat(&file.master));
            let mut after = before.clone();
            edit(&mut after);
            if after == before {
                return Ok(());
            }
            let text = file.save_series(&item.text, &before, &after)?;
            self.put_calendar_item(calendar, uid, &text, Some(&item.revision))
                .await?;
            Ok(())
        })
    }

    /// Edits one occurrence, this and the following ones, or all of them.
    /// `edit` gets the occurrence as [`Self::event_at`] gives it. A one-off
    /// event is edited whatever the scope.
    ///
    /// - [`Scope::This`] saves the edit as the instance's own, over the
    ///   series. Changing `repeat` is refused with `InvalidArgument`: one
    ///   instance can't repeat.
    /// - [`Scope::ThisAndFollowing`] splits the series at the instance and
    ///   edits the new series that starts there, or the whole series when
    ///   this is its first instance.
    /// - [`Scope::All`] edits the series: a changed field is changed for
    ///   every instance, and a changed time moves every instance by as much.
    ///   Instances edited alone keep their own changes.
    pub async fn edit_occurrence(
        &self,
        occurrence: &Occurrence,
        scope: Scope,
        mut edit: impl FnMut(&mut Event),
    ) -> Result<(), Error> {
        let (calendar, uid) = (occurrence.calendar.as_str(), occurrence.uid.as_str());
        let Some(instant) = occurrence.recurrence_id else {
            return self.edit_event(calendar, uid, edit).await;
        };
        match scope {
            Scope::This => self.edit_instance(calendar, uid, instant, &mut edit).await,
            Scope::All => {
                self.edit_series_from(calendar, uid, instant, &mut edit)
                    .await
            }
            Scope::ThisAndFollowing => {
                // An edit that changes nothing writes nothing, a split
                // included.
                let local = self.local_timezone().await?;
                let item = self.calendar_item(calendar, uid).await?;
                let file = File::read(&item, calendar, uid)?;
                let view = event_from(&file.instance(instant, local), series_repeat(&file.master));
                let mut edited = view.clone();
                edit(&mut edited);
                if edited == view {
                    return Ok(());
                }
                // Split once: an edit that meets a conflict is made again on
                // the new series, not split again.
                let successor = retry!(async {
                    let item = self.calendar_item(calendar, uid).await?;
                    self.split_series(calendar, uid, instant, &item.revision)
                        .await
                })?;
                match successor {
                    Some(successor) => self.edit_event(calendar, &successor, edit).await,
                    None => {
                        self.edit_series_from(calendar, uid, instant, &mut edit)
                            .await
                    }
                }
            }
        }
    }

    /// Removes an event, or a whole series. Its file goes too, unless other
    /// items share it.
    pub async fn remove_event(&self, calendar: &str, uid: &str) -> Result<(), Error> {
        retry!(async {
            let item = self.calendar_item(calendar, uid).await?;
            File::read(&item, calendar, uid)?;
            self.remove_calendar_item(calendar, uid, &item.revision)
                .await
        })
    }

    /// Removes one occurrence, this and the following ones, or all of them.
    /// A one-off event is removed whatever the scope, and so is a series
    /// removed from its first instance on.
    pub async fn remove_occurrence(
        &self,
        occurrence: &Occurrence,
        scope: Scope,
    ) -> Result<(), Error> {
        let (calendar, uid) = (occurrence.calendar.as_str(), occurrence.uid.as_str());
        let Some(instant) = occurrence.recurrence_id else {
            return self.remove_event(calendar, uid).await;
        };
        retry!(async {
            let item = self.calendar_item(calendar, uid).await?;
            let revision = &item.revision;
            match scope {
                Scope::This => self
                    .exclude_occurrence(calendar, uid, instant, revision)
                    .await
                    .map(drop),
                Scope::ThisAndFollowing => self
                    .truncate_series(calendar, uid, instant, revision)
                    .await
                    .map(drop),
                Scope::All => self.remove_calendar_item(calendar, uid, revision).await,
            }
        })
    }

    /// Undoes the edits made to one instance of a series alone, so it is as
    /// the series has it again. Refused with `NotFound` if there are none.
    pub async fn revert_occurrence(&self, occurrence: &Occurrence) -> Result<(), Error> {
        let (calendar, uid) = (occurrence.calendar.as_str(), occurrence.uid.as_str());
        let Some(instant) = occurrence.recurrence_id else {
            return Err(Error::InvalidArgument(format!(
                "{uid} in {calendar} is no series, so it has no instance to revert"
            )));
        };
        retry!(async {
            let item = self.calendar_item(calendar, uid).await?;
            self.delete_override(calendar, uid, instant, &item.revision)
                .await
                .map(drop)
        })
    }

    /// [`Scope::This`]: the edit saved as the instance's own component.
    async fn edit_instance(
        &self,
        calendar: &str,
        uid: &str,
        instant: DateTime<Utc>,
        edit: &mut impl FnMut(&mut Event),
    ) -> Result<(), Error> {
        let local = self.local_timezone().await?;
        retry!(async {
            let item = self.calendar_item(calendar, uid).await?;
            let file = File::read(&item, calendar, uid)?;
            let mut instance = file.instance(instant, local);
            let before = event_from(&instance, series_repeat(&file.master));
            let mut after = before.clone();
            edit(&mut after);
            if after == before {
                return Ok(());
            }
            if after.repeat != before.repeat {
                return Err(Error::InvalidArgument(
                    "one occurrence can't repeat; edit the series to change how it repeats".into(),
                ));
            }
            apply_event(&mut instance, &before, &after);
            // An instance's own component never carries the series' rule,
            // which `apply_event` rewrites on an all-day toggle.
            instance.rrule = None;
            touch_event(&mut instance);
            let text = ical::upsert_vevent(&item.text, &instance);
            let text = with_extras(
                &text,
                calendar,
                uid,
                instance.recurrence_id,
                &before,
                &after,
            )?;
            self.put_calendar_item(calendar, uid, &text, Some(&item.revision))
                .await?;
            Ok(())
        })
    }

    /// [`Scope::All`] from an instance: `edit` works on the instance, and what
    /// it changed goes onto the series, times as a shift.
    async fn edit_series_from(
        &self,
        calendar: &str,
        uid: &str,
        instant: DateTime<Utc>,
        edit: &mut impl FnMut(&mut Event),
    ) -> Result<(), Error> {
        let local = self.local_timezone().await?;
        retry!(async {
            let item = self.calendar_item(calendar, uid).await?;
            let file = File::read(&item, calendar, uid)?;
            let repeat = series_repeat(&file.master);
            let view = event_from(&file.instance(instant, local), repeat.clone());
            let mut edited = view.clone();
            edit(&mut edited);
            if edited == view {
                return Ok(());
            }
            let before = event_from(&file.master, repeat);
            let after = onto_series(&before, &view, &edited);
            let text = file.save_series(&item.text, &before, &after)?;
            self.put_calendar_item(calendar, uid, &text, Some(&item.revision))
                .await?;
            Ok(())
        })
    }
}

/// The series `series` with what changed from `view` to `edited`, an
/// instance of it, applied: fields as they are, times as a shift.
fn onto_series(series: &Event, view: &Event, edited: &Event) -> Event {
    let mut after = series.clone();
    macro_rules! carry {
        ($($field:ident),*) => {$(
            if view.$field != edited.$field {
                after.$field.clone_from(&edited.$field);
            }
        )*};
    }
    carry!(
        summary,
        description,
        location,
        repeat,
        alarms,
        attendees,
        organizer,
        status,
        busy,
        privacy,
        categories,
        url,
        color,
        conferences
    );
    if view.start != edited.start {
        after.start = shifted(series.start, view.start, edited.start);
    }
    if view.end != edited.end {
        after.end = shifted(series.end, view.end, edited.end);
    }
    after
}

/// `text` with the extras of the component `uid` at `recurrence_id` changed
/// from `before`'s to `after`'s. cosmic-pim's patch of an event leaves those
/// lines alone, so they go on after it.
fn with_extras(
    text: &str,
    calendar: &str,
    uid: &str,
    recurrence_id: Option<pim::EventTime>,
    before: &Event,
    after: &Event,
) -> Result<String, Error> {
    syzygy_format::patch_event(
        text,
        uid,
        recurrence_id,
        &event_extras(before),
        &event_extras(after),
    )
    .ok_or_else(|| Error::NotFound(format!("no event {uid} in {calendar}")))
}

/// `time` moved as `from` moved to `to`, on the wall clock, and made the kind
/// of time `to` is: a series moves as its instance was moved.
fn shifted(time: Time, from: Time, to: Time) -> Time {
    let delta = own_frame(time_to(to)) - own_frame(time_to(from));
    time_from(time_to(to).with_naive(own_frame(time_to(time)) + delta))
}

/// The components with one UID in a file: the event or series, and the
/// instances edited alone.
struct File {
    calendar: String,
    uid: String,
    master: pim::Event,
    overrides: Vec<pim::Event>,
}

impl File {
    fn read(item: &Item, calendar: &str, uid: &str) -> Result<Self, Error> {
        let (overrides, masters): (Vec<_>, Vec<_>) = ical::parse_ics(&item.text, calendar, "")
            .into_iter()
            .filter(|event| event.uid == uid)
            .partition(|event| event.recurrence_id.is_some());
        let master = masters
            .into_iter()
            .next()
            .ok_or_else(|| Error::NotFound(format!("no event {uid} in {calendar}")))?;
        Ok(Self {
            calendar: calendar.to_owned(),
            uid: uid.to_owned(),
            master,
            overrides,
        })
    }

    /// The component behind the instance at `instant`: its own, or one made
    /// from the series and placed there, named as RFC 5545 names instances.
    fn instance(&self, instant: DateTime<Utc>, local: Tz) -> pim::Event {
        let own = self.overrides.iter().find(|over| {
            over.recurrence_id
                .is_some_and(|rid| pim::instant_of(rid, local) == Some(instant))
        });
        if let Some(own) = own {
            return own.clone();
        }
        let master = &self.master;
        let rid = pim::rid_for(master.start, instant, local);
        let length = own_frame(master.end) - own_frame(master.start);
        let mut instance = master.clone();
        instance.recurrence_id = Some(rid);
        instance.start = rid;
        instance.end = master.end.with_naive(own_frame(rid) + length);
        instance.rrule = None;
        instance.exdates.clear();
        // What the series says about its instances is not the instance's to
        // repeat.
        instance.other.retain(|line| {
            let name = line
                .split([';', ':'])
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            !matches!(name.as_str(), "RDATE" | "EXDATE" | "EXRULE" | "RRULE")
        });
        instance
    }

    /// `text` with the series edited from `before` to `after`.
    ///
    /// When the series moves, its exclusions and the RECURRENCE-IDs of its
    /// instances' own components move by as much, as cosmic-pim's
    /// `Store::save_series` does on disk, and an instance that kept the
    /// series' time moves along. Each moved component is a new one, keyed by
    /// its new RECURRENCE-ID, so every old one goes before any moved one is
    /// written, or a shift by one interval would land on its neighbour.
    /// A series made one-off loses both, which no longer name anything.
    fn save_series(&self, text: &str, before: &Event, after: &Event) -> Result<String, Error> {
        let mut series = self.master.clone();
        apply_event(&mut series, before, after);
        touch_event(&mut series);
        let was = self.master.start;
        let shift = own_frame(series.start) - own_frame(was);
        let kind_changed = was.is_all_day() != series.start.is_all_day();
        let stopped = series.rrule.is_none() && self.master.rrule.is_some();
        let moved = !shift.is_zero() || kind_changed;
        if stopped {
            series.exdates.clear();
        } else if moved {
            for exdate in &mut series.exdates {
                *exdate += shift;
            }
        }
        let mut text = ical::upsert_vevent(text, &series);
        text = with_extras(&text, &self.calendar, &self.uid, None, before, after)?;
        if !(stopped || moved) || self.overrides.is_empty() {
            return Ok(text);
        }

        for over in &self.overrides {
            if let ical::Removal::Rewritten(rest) =
                ical::remove_vevent(&text, &self.calendar, "", &self.uid, over.recurrence_id)
            {
                text = rest;
            }
        }
        if stopped {
            return Ok(text);
        }
        for over in &self.overrides {
            let Some(old) = over.recurrence_id else {
                continue;
            };
            let mut moved = over.clone();
            moved.recurrence_id = Some(series.start.with_naive(own_frame(old) + shift));
            if own_frame(over.start) == own_frame(old) {
                let length = own_frame(over.end) - own_frame(over.start);
                moved.start = series.start.with_naive(own_frame(over.start) + shift);
                moved.end = series.end.with_naive(own_frame(moved.start) + length);
            }
            text = ical::upsert_vevent(&text, &moved);
        }
        Ok(text)
    }
}
