// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! `syzygyd`, the service that owns the user's calendars, tasks and contacts
//! on COSMIC and serves them on the session bus.
//!
//! The data stays where cosmic-pim keeps it: vdir collections under
//! `$XDG_DATA_HOME/calendars` and `$XDG_DATA_HOME/contacts` are the source of
//! truth, and cosmic-pim's SQLite index is a cache shared with every other
//! process that reads them. The daemon is the main writer, not the only one;
//! changes made by other processes are picked up and announced like its own.
//!
//! A library as well as a binary, so the tests can run it in-process.
