//! The directory as `getDirectory` answers it.

use super::directory::Directory;

/// Writes the directory, with who is on call at `now` (Unix seconds).
///
/// # Errors
///
/// When a list is longer than Cap'n Proto allows.
pub fn write_directory(
    directory: &Directory,
    now: u64,
    mut out: commands::master_capnp::directory::Builder<'_>,
) -> Result<(), ::capnp::Error> {
    let users = directory.users();
    let mut list = out.reborrow().init_users(len(users.len())?);
    for (index, user) in users.iter().enumerate() {
        let mut entry = list.reborrow().get(len(index)?);
        entry.set_id(user.id());
        entry.set_name(user.name());
        let contacts = user.contacts();
        let mut ways = entry.init_contacts(len(contacts.len())?);
        for (at, contact) in contacts.iter().enumerate() {
            let mut way = ways.reborrow().get(len(at)?);
            way.set_kind(contact.kind());
            way.set_value(contact.value());
        }
    }
    let groups = directory.groups();
    let mut list = out.init_groups(len(groups.len())?);
    for (index, group) in groups.iter().enumerate() {
        let mut entry = list.reborrow().get(len(index)?);
        entry.set_id(group.id());
        entry.set_name(group.name());
        texts(
            entry.reborrow().init_members(len(group.members().len())?),
            group.members(),
        )?;
        texts(
            entry.reborrow().init_groups(len(group.groups().len())?),
            group.groups(),
        )?;
        let everyone = directory.everyone(group);
        texts(
            entry.reborrow().init_everyone(len(everyone.len())?),
            &everyone,
        )?;
        texts(
            entry.reborrow().init_on_call(len(group.on_call().len())?),
            group.on_call(),
        )?;
        if let Some((start, shift_hours)) = group.rotation() {
            entry.set_rotation_start(start);
            entry.set_shift_hours(shift_hours);
        }
        let answering = group.on_call_at(now);
        texts(
            entry.reborrow().init_on_call_now(len(answering.len())?),
            answering,
        )?;
        let runbooks = group.runbooks();
        let mut links = entry.init_runbooks(len(runbooks.len())?);
        for (at, runbook) in runbooks.iter().enumerate() {
            let mut link = links.reborrow().get(len(at)?);
            link.set_title(runbook.title());
            link.set_url(runbook.url());
        }
    }
    Ok(())
}

/// Fills a text list from `items`.
fn texts<S: AsRef<str>>(
    mut list: ::capnp::text_list::Builder<'_>,
    items: &[S],
) -> Result<(), ::capnp::Error> {
    for (index, item) in items.iter().enumerate() {
        list.set(len(index)?, item.as_ref());
    }
    Ok(())
}

/// A list length or index as Cap'n Proto's `u32`.
fn len(n: usize) -> Result<u32, ::capnp::Error> {
    u32::try_from(n).map_err(|_| ::capnp::Error::failed(String::from("list too long")))
}
