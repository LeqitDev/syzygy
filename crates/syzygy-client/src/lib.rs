// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! A typed async client for `syzygyd`, the service that owns the user's
//! calendars, tasks and contacts on COSMIC.
//!
//! Items travel as the verbatim iCalendar and vCard bytes they are stored as,
//! each with a revision to hand back on writes. With the `model` feature the
//! client also parses them into cosmic-pim's model types.
