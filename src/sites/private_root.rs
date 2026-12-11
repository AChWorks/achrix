// SPDX-License-Identifier: MPL-2.0
use crate::config::topology::Topology;
use laravel::{Error, Result};
use std::{fs, io::Write, path::Path};
use uuid::Uuid;

const MARKER: &str = ".achrix-site-owner";

fn failure(id: Uuid, phase: &str, error: impl std::fmt::Display) -> Error {
    Error::msg(format!("Site {id}: {phase}: {error}"))
}

fn verify_marker(root: &Path, id: Uuid) -> Result<()> {
    let path = root.join(MARKER);
    let meta =
        fs::symlink_metadata(&path).map_err(|e| failure(id, "read private-root ownership", e))?;
    if !meta.file_type().is_file() {
        return Err(Error::msg(format!(
            "Site {id}: invalid private-root ownership marker"
        )));
    }
    let actual =
        fs::read_to_string(path).map_err(|e| failure(id, "read private-root ownership", e))?;
    if actual != format!("{id}\n") {
        return Err(Error::msg(format!(
            "Site {id}: private root belongs to another identity"
        )));
    }
    Ok(())
}

pub fn verify(topology: &Topology, id: Uuid) -> Result<()> {
    let root = topology.private_root(id, &laravel::config().app.public_path(""))?;
    verify_marker(&root, id)
}

// Initial registration may claim only an empty, pre-provisioned root, or
// reconcile a previously committed marker for the exact identity.
pub fn initialize(topology: &Topology, id: Uuid) -> Result<()> {
    let root = topology.private_root(id, &laravel::config().app.public_path(""))?;
    match fs::symlink_metadata(root.join(MARKER)) {
        Ok(_) => return verify_marker(&root, id),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(failure(id, "inspect private-root ownership", e)),
    }
    if fs::read_dir(&root)
        .map_err(|e| failure(id, "inspect private root", e))?
        .next()
        .is_some()
    {
        return Err(Error::msg(format!(
            "Site {id}: unowned nonempty private root; inspect retained files before adoption"
        )));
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
    fs::File::open(&root)
        .and_then(|directory| directory.sync_all())
        .map_err(|e| failure(id, "sync private root", e))?;
    verify_marker(&root, id)
}
