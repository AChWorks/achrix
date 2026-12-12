// SPDX-License-Identifier: MPL-2.0
use crate::config::topology::Topology;
use laravel::{Error, Result};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
use uuid::Uuid;

const MARKER: &str = ".achrix-site-owner";

fn failure(id: Uuid, phase: &str, error: impl std::fmt::Display) -> Error {
    Error::msg(format!("Site {id}: {phase}: {error}"))
}

fn matching_marker(root: &Path, id: Uuid) -> Result<fs::File> {
    let path = root.join(MARKER);
    let meta =
        fs::symlink_metadata(&path).map_err(|e| failure(id, "read private-root ownership", e))?;
    if !meta.file_type().is_file() {
        return Err(Error::msg(format!(
            "Site {id}: invalid private-root ownership marker"
        )));
    }
    let mut file =
        fs::File::open(path).map_err(|e| failure(id, "open private-root ownership", e))?;
    let mut actual = String::new();
    file.read_to_string(&mut actual)
        .map_err(|e| failure(id, "read private-root ownership", e))?;
    if actual != format!("{id}\n") {
        return Err(Error::msg(format!(
            "Site {id}: private root belongs to another identity"
        )));
    }
    Ok(file)
}

fn verify_marker(root: &Path, id: Uuid) -> Result<()> {
    matching_marker(root, id).map(drop)
}

fn reconcile_marker_with(
    root: &Path,
    id: Uuid,
    synchronize: impl FnOnce(fs::File, &Path) -> std::io::Result<()>,
) -> Result<()> {
    let file = matching_marker(root, id)?;
    synchronize(file, root).map_err(|e| failure(id, "confirm private-root ownership durability", e))
}

fn reconcile_marker(root: &Path, id: Uuid) -> Result<()> {
    reconcile_marker_with(root, id, |file, root| {
        file.sync_all()?;
        fs::File::open(root)?.sync_all()
    })
}

pub fn reconcile(topology: &Topology, id: Uuid) -> Result<()> {
    let root = topology.private_root(id, &laravel::config().app.public_path(""))?;
    reconcile_marker(&root, id)
}

pub fn verify(topology: &Topology, id: Uuid) -> Result<()> {
    let root = topology.private_root(id, &laravel::config().app.public_path(""))?;
    verify_marker(&root, id)
}

/// Read-only preflight shares the existing initial registration ownership rule.
pub(crate) fn inspect(topology: &Topology, id: Uuid) -> Result<bool> {
    let root = topology.private_root(id, &laravel::config().app.public_path(""))?;
    inspect_root(&root, id)
}

fn inspect_root(root: &Path, id: Uuid) -> Result<bool> {
    match fs::symlink_metadata(root.join(MARKER)) {
        Ok(_) => {
            verify_marker(root, id)?;
            return Ok(true);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(failure(id, "inspect private-root ownership", e)),
    }
    if fs::read_dir(root)
        .map_err(|e| failure(id, "inspect private root", e))?
        .next()
        .transpose()
        .map_err(|e| failure(id, "inspect private root entry", e))?
        .is_some()
    {
        return Err(Error::msg(format!(
            "Site {id}: unowned nonempty private root; inspect retained files before adoption"
        )));
    }
    Ok(false)
}

// Initial registration may claim only an empty, pre-provisioned root, or
// reconcile a previously committed marker for the exact identity.
pub fn initialize(topology: &Topology, id: Uuid) -> Result<()> {
    let root = topology.private_root(id, &laravel::config().app.public_path(""))?;
    if inspect_root(&root, id)? {
        return reconcile_marker(&root, id);
    }
    let mut pending = tempfile::Builder::new()
        .prefix(".achrix-owner-pending-")
        .tempfile_in(&root)
        .map_err(|e| failure(id, "stage private-root ownership", e))?;
    writeln!(pending, "{id}").map_err(|e| failure(id, "write private-root ownership", e))?;
    pending
        .as_file()
        .sync_all()
        .map_err(|e| failure(id, "sync private-root ownership", e))?;
    match pending.persist_noclobber(root.join(MARKER)) {
        Ok(_) => {}
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(failure(id, "commit private-root ownership", e.error)),
    }
    reconcile_marker(&root, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_marker_is_not_confirmed_until_durable() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::from_u128(1);
        fs::write(dir.path().join(MARKER), format!("{id}\n")).unwrap();
        let failure = reconcile_marker_with(dir.path(), id, |_, _| {
            Err(std::io::Error::other("synthetic directory sync failure"))
        })
        .unwrap_err();
        assert!(
            failure
                .to_string()
                .contains("confirm private-root ownership durability")
        );
        assert_eq!(
            fs::read_to_string(dir.path().join(MARKER)).unwrap(),
            format!("{id}\n")
        );
        reconcile_marker(dir.path(), id).unwrap();
        assert!(reconcile_marker(dir.path(), Uuid::from_u128(2)).is_err());
    }
}
