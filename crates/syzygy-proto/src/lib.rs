// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The D-Bus contract between `syzygyd` and its clients: the bus name, object
//! paths and interface names, the structs that cross the bus, the errors it
//! answers with, and zbus proxies for every interface.
//!
//! Nothing here is specific to Rust clients; it is the same contract a client
//! in any language speaks. `syzygy-client` builds its typed API on top.
