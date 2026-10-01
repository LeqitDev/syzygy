// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Contacts, groups and photos.

use cosmic_pim_core::{model as pim, vcard};

use syzygy_format::{CardExtras, PatchError};

use super::convert::{apply_contact, card_extras, contact_from};
use super::{Contact, Group, Photo};
use crate::{Client, Error, Item};

impl Client {
    /// The contact `uid` in `book`. Refused with `InvalidArgument` for a
    /// group; see [`Self::group`].
    pub async fn contact(&self, book: &str, uid: &str) -> Result<Contact, Error> {
        let item = self.contact_item(book, uid).await?;
        let card = person(&item, book, uid)?;
        Ok(contact_from(&card, &extras(&item, uid)))
    }

    /// Creates a contact in `book`, as a file of its own, and returns its new
    /// UID.
    pub async fn create_contact(&self, book: &str, contact: &Contact) -> Result<String, Error> {
        let mut new = pim::Contact::draft(book);
        let blank = contact_from(&new, &CardExtras::default());
        apply_contact(&mut new, &blank, contact);
        let text = vcard::to_vcard(&new);
        let text = syzygy_format::patch_card(&text, &new.uid, &card_extras(contact))
            .map_err(|error| refused(error, book, &new.uid))?;
        self.put_contact_item(book, &new.uid, &text, None).await?;
        Ok(new.uid)
    }

    /// Edits a contact: `edit` gets it as it is now and changes what it will.
    /// As with [`Self::edit_todo`], only what `edit` changed is written, and
    /// it runs again if someone else changed the card in between.
    pub async fn edit_contact(
        &self,
        book: &str,
        uid: &str,
        mut edit: impl FnMut(&mut Contact),
    ) -> Result<(), Error> {
        retry!(async {
            let item = self.contact_item(book, uid).await?;
            let mut card = person(&item, book, uid)?;
            let before = contact_from(&card, &extras(&item, uid));
            let mut after = before.clone();
            edit(&mut after);
            if after == before {
                return Ok(());
            }
            apply_contact(&mut card, &before, &after);
            let text = vcard::patch_vcard(&item.text, &card).ok_or_else(|| no_card(book, uid))?;
            // What cosmic-pim doesn't model goes on after, onto the lines it
            // left alone.
            let text = syzygy_format::patch_card(&text, uid, &card_extras(&after))
                .map_err(|error| refused(error, book, uid))?;
            self.put_contact_item(book, uid, &text, Some(&item.revision))
                .await?;
            Ok(())
        })
    }

    /// Removes a contact or a group. Its file goes too, unless other cards
    /// share it.
    pub async fn remove_contact(&self, book: &str, uid: &str) -> Result<(), Error> {
        retry!(async {
            let item = self.contact_item(book, uid).await?;
            card(&item, book, uid)?;
            self.remove_contact_item(book, uid, &item.revision).await
        })
    }

    /// The group `uid` in `book`. Refused with `InvalidArgument` for a
    /// person; see [`Self::contact`].
    pub async fn group(&self, book: &str, uid: &str) -> Result<Group, Error> {
        let item = self.contact_item(book, uid).await?;
        Ok(group_from(&group_card(&item, book, uid)?))
    }

    /// Creates a group in `book` and returns its new UID.
    pub async fn create_group(&self, book: &str, group: &Group) -> Result<String, Error> {
        let uid = pim::Contact::draft(book).uid;
        let mut text = vcard::group_vcard(&group.name, &uid, vcard::WriteVersion::V4);
        if !group.members.is_empty() {
            let members: Vec<String> = group
                .members
                .iter()
                .map(|member| vcard::member_uri(member))
                .collect();
            text = vcard::set_members(&text, &uid, &members).ok_or_else(|| no_card(book, &uid))?;
        }
        self.put_contact_item(book, &uid, &text, None).await?;
        Ok(uid)
    }

    /// Renames a group or changes its members: `edit` gets it as it is now,
    /// as with [`Self::edit_contact`].
    pub async fn edit_group(
        &self,
        book: &str,
        uid: &str,
        mut edit: impl FnMut(&mut Group),
    ) -> Result<(), Error> {
        retry!(async {
            let item = self.contact_item(book, uid).await?;
            let card = group_card(&item, book, uid)?;
            let before = group_from(&card);
            let mut after = before.clone();
            edit(&mut after);
            if after == before {
                return Ok(());
            }
            let mut text = item.text.clone();
            if before.name != after.name {
                let mut renamed = card.clone();
                renamed.display_name.clone_from(&after.name);
                text = vcard::patch_vcard(&text, &renamed).ok_or_else(|| no_card(book, uid))?;
            }
            if before.members != after.members {
                // A member still there keeps the URI it was written with, and
                // members named some other way than by UID stay.
                let members: Vec<String> = after
                    .members
                    .iter()
                    .map(|member| {
                        card.members
                            .iter()
                            .find(|uri| vcard::member_uid(uri) == Some(member))
                            .cloned()
                            .unwrap_or_else(|| vcard::member_uri(member))
                    })
                    .chain(
                        card.members
                            .iter()
                            .filter(|uri| vcard::member_uid(uri).is_none())
                            .cloned(),
                    )
                    .collect();
                text =
                    vcard::set_members(&text, uid, &members).ok_or_else(|| no_card(book, uid))?;
            }
            self.put_contact_item(book, uid, &text, Some(&item.revision))
                .await?;
            Ok(())
        })
    }

    /// The photo of the contact `uid`, if it has one.
    pub async fn contact_photo(&self, book: &str, uid: &str) -> Result<Option<Photo>, Error> {
        let item = self.contact_item(book, uid).await?;
        card(&item, book, uid)?;
        // `photo` reads the first card of what it is given; a file may hold
        // several.
        let photo = vcard::card_segment(&item.text, uid)
            .as_deref()
            .and_then(vcard::photo);
        Ok(photo.map(|photo| match photo {
            vcard::Photo::Bytes { data, content_type } => Photo::Bytes {
                data,
                mime: content_type,
            },
            vcard::Photo::Uri(uri) => Photo::Uri(uri),
        }))
    }

    /// Sets the photo of the contact `uid` to `data`, an image of MIME type
    /// `mime` such as `image/jpeg`, replacing any it had.
    pub async fn set_contact_photo(
        &self,
        book: &str,
        uid: &str,
        data: &[u8],
        mime: &str,
    ) -> Result<(), Error> {
        retry!(async {
            let item = self.contact_item(book, uid).await?;
            card(&item, book, uid)?;
            let text =
                vcard::set_photo(&item.text, uid, data, mime).ok_or_else(|| no_card(book, uid))?;
            self.put_contact_item(book, uid, &text, Some(&item.revision))
                .await?;
            Ok(())
        })
    }

    /// Removes the photo of the contact `uid`, if it has one.
    pub async fn remove_contact_photo(&self, book: &str, uid: &str) -> Result<(), Error> {
        retry!(async {
            let item = self.contact_item(book, uid).await?;
            if !card(&item, book, uid)?.has_photo {
                return Ok(());
            }
            let text = vcard::remove_photo(&item.text, uid).ok_or_else(|| no_card(book, uid))?;
            self.put_contact_item(book, uid, &text, Some(&item.revision))
                .await?;
            Ok(())
        })
    }
}

fn group_from(card: &pim::Contact) -> Group {
    Group {
        name: card.label(),
        members: card
            .members
            .iter()
            .filter_map(|uri| vcard::member_uid(uri))
            .map(str::to_owned)
            .collect(),
    }
}

/// The card `uid` in a file, person or group, as cosmic-pim reads it.
fn card(item: &Item, book: &str, uid: &str) -> Result<pim::Contact, Error> {
    vcard::parse_vcards(&item.text, book, "")
        .into_iter()
        .find(|card| card.uid == uid)
        .ok_or_else(|| no_card(book, uid))
}

fn person(item: &Item, book: &str, uid: &str) -> Result<pim::Contact, Error> {
    let card = card(item, book, uid)?;
    if card.is_group {
        return Err(Error::InvalidArgument(format!(
            "{uid} in {book} is a group, not a contact"
        )));
    }
    Ok(card)
}

fn group_card(item: &Item, book: &str, uid: &str) -> Result<pim::Contact, Error> {
    let card = card(item, book, uid)?;
    if !card.is_group {
        return Err(Error::InvalidArgument(format!(
            "{uid} in {book} is a contact, not a group"
        )));
    }
    Ok(card)
}

/// What the card `uid` carries beyond cosmic-pim's model.
fn extras(item: &Item, uid: &str) -> CardExtras {
    syzygy_format::read_card(&item.text, uid).unwrap_or_default()
}

fn refused(error: PatchError, book: &str, uid: &str) -> Error {
    match error {
        PatchError::NoCard => no_card(book, uid),
        PatchError::Invalid(why) => Error::InvalidArgument(why),
    }
}

fn no_card(book: &str, uid: &str) -> Error {
    Error::NotFound(format!("no card {uid} in {book}"))
}
