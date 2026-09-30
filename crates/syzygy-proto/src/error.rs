// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

use zbus::DBusError;

/// What `syzygyd` answers with when a call fails. On the bus each variant is
/// an error name under [`crate::ERROR_PREFIX`], `…Error.NotFound` and so on,
/// with the message as its only argument.
///
/// Messages are for logs and developers, in English; clients word what they
/// show the user themselves.
#[derive(Debug, DBusError)]
#[zbus(prefix = "io.github.leqitdev.Syzygy.Error")]
pub enum Error {
    /// The call failed at the D-Bus level, before `syzygyd` answered.
    #[zbus(error)]
    ZBus(zbus::Error),
    /// No collection or item by that name.
    NotFound(String),
    /// An argument was malformed, such as a date that is not a date.
    InvalidArgument(String),
    /// The stored data could not be read as what it should be, such as a
    /// file that is not UTF-8.
    InvalidData(String),
    /// The collection or item cannot be written.
    ReadOnly(String),
    /// The item changed since the revision the caller named.
    Conflict(String),
    /// Anything else: the store could not be read or written.
    Failed(String),
}
