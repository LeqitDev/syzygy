// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The published interface description, `data/io.github.leqitdev.Syzygy.xml`,
//! is what the daemon serves. Clients in other languages generate bindings
//! from it, so it must not go stale: when an interface changes, this fails
//! until the file is written again with `SYZYGY_BLESS=1`.

mod common;

use common::{Data, Harness};
use syzygy_proto::{BUS_NAME, OBJECT_PATH};

const PUBLISHED: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../data/io.github.leqitdev.Syzygy.xml"
);

const HEADER: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<!--
  syzygy's D-Bus interfaces, all on the object /io/github/leqitdev/Syzygy of
  io.github.leqitdev.Syzygy on the session bus. docs/dbus-api.md says what
  they mean.

  Taken from the running daemon by crates/syzygyd/tests/interface.rs, which
  fails when this file and the daemon disagree. To write it again:
    SYZYGY_BLESS=1 cargo nextest run -p syzygyd --test interface

  SPDX-License-Identifier: MPL-2.0
-->
"#;

/// syzygy's own interfaces from the daemon's introspection data, without the
/// standard ones every object has.
fn ours(introspection: &str) -> String {
    let mut out = format!("{HEADER}<node name=\"{OBJECT_PATH}\">\n");
    let mut rest = introspection;
    while let Some(start) = rest.find(&format!("<interface name=\"{BUS_NAME}.")) {
        let from = rest[..start].rfind('\n').map_or(start, |line| line + 1);
        let end = rest[start..]
            .find("</interface>")
            .map(|end| start + end + "</interface>".len())
            .expect("an interface without an end");
        out.push_str(&rest[from..end]);
        out.push('\n');
        rest = &rest[end..];
    }
    out.push_str("</node>\n");
    out
}

#[tokio::test]
async fn the_published_interfaces_are_the_served_ones() {
    let harness = Harness::start(Data::new()).await;
    let connection = harness.connect().await;
    let introspectable = zbus::fdo::IntrospectableProxy::builder(&connection)
        .destination(BUS_NAME)
        .unwrap()
        .path(OBJECT_PATH)
        .unwrap()
        .build()
        .await
        .unwrap();
    let served = ours(&introspectable.introspect().await.unwrap());

    if std::env::var_os("SYZYGY_BLESS").is_some() {
        std::fs::write(PUBLISHED, &served).unwrap();
        return;
    }
    let published = std::fs::read_to_string(PUBLISHED).unwrap_or_default();
    assert!(
        published == served,
        "data/io.github.leqitdev.Syzygy.xml is not what the daemon serves; \
         if the interfaces changed on purpose, write it again with\n  \
         SYZYGY_BLESS=1 cargo nextest run -p syzygyd --test interface\n\
         and say what changed in docs/dbus-api.md"
    );
}
