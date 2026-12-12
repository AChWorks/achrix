// SPDX-License-Identifier: MPL-2.0
//! Independent, offline restoration into pre-provisioned, unregistered
//! targets. Native PostgreSQL owns the transaction; each filesystem root
//! is installed from a verified private sibling stage. An exact transaction
//! receipt and byte/link comparison distinguish a committed retry from
//! unrelated retained data. No registration, access grant or activation.
use super::{DATABASE, Manifest, PRIVATE, PUBLICATION, Postgres, open_capture, zip_error};
use crate::{
    config::topology::{Scope, Topology},
    digest,
    lifecycle::OfflineMaintenance,
    sites::{catalog, migrations, ownership, private_root},
};
use flate2::read::MultiGzDecoder;
use laravel::{Error, Result, db, task};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Seek},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::{NamedTempFile, TempDir};
use uuid::Uuid;
use zip::ZipArchive;

// Compare the native client target with the already observed framework
// connection, even before a new database has an ownership table.
const TARGET_SQL: &str = "SELECT json_build_object('database',current_database(),'database_oid',(SELECT oid FROM pg_database WHERE datname=current_database()),'role',current_user,'address',inet_server_addr()::text,'port',inet_server_port(),'server_version',current_setting('server_version_num'),'server_start',extract(epoch FROM pg_postmaster_start_time()))::text";

fn normal_path(path: &Path) -> Result<PathBuf> {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => result.push(name),
            Component::CurDir => {}
            _ => {
                return Err(Error::msg(
                    "Capture archive contains a path outside its root",
                ));
            }
        }
    }
    Ok(result)
}

fn validate_link(path: &Path, link: &Path, hard: bool) -> Result<()> {
    let mut target = if hard {
        PathBuf::new()
    } else {
        path.parent().unwrap_or(Path::new("")).to_owned()
    };
    for part in link.components() {
        match part {
            Component::Normal(name) => target.push(name),
            Component::CurDir => {}
            Component::ParentDir if !hard && target.pop() => {}
            _ => {
                return Err(Error::msg(
                    "Capture archive contains a link outside its root",
                ));
            }
        }
    }
    if target.as_os_str().is_empty() {
        return Err(Error::msg("Capture archive link has no retained target"));
    }
    Ok(())
}

/// Inspect archive metadata before using the maintained streaming tar
/// extractor; do not normalize away a rejected path or skip an entry.
fn validate_tar(file: &File) -> Result<()> {
    let mut file = file;
    file.rewind()?;
    let mut archive = tar::Archive::new(MultiGzDecoder::new(file));
    let mut seen = BTreeSet::new();
    for item in archive.entries()? {
        let entry = item?;
        let path = normal_path(&entry.path()?)?;
        let kind = entry.header().entry_type();
        if !seen.insert(path.clone()) {
            return Err(Error::msg("Capture archive contains duplicate paths"));
        }
        if path.as_os_str().is_empty() && !kind.is_dir() {
            return Err(Error::msg("Invalid capture root entry"));
        }
        if kind.is_symlink() || kind.is_hard_link() {
            let link = entry
                .link_name()?
                .ok_or_else(|| Error::msg("Capture archive link has no target"))?;
            validate_link(&path, &link, kind.is_hard_link())?;
        } else if !kind.is_dir() && !kind.is_file() {
            return Err(Error::msg(
                "Capture archive contains a non-portable filesystem entry; inspect source root",
            ));
        }
    }
    Ok(())
}

/// Exact retained bytes, names, ordinary modes and intra-root hard-link
/// relationships. The inode numbers themselves are host-local.
#[derive(Debug, PartialEq, Eq)]
enum Item {
    Directory(u32),
    File {
        mode: u32,
        sha256: String,
        bytes: i64,
        first_link: PathBuf,
    },
    Link(PathBuf),
}

fn inventory(root: &Path, sync: bool) -> Result<BTreeMap<PathBuf, Item>> {
    fn walk(
        root: &Path,
        relative: &Path,
        entries: &mut BTreeMap<PathBuf, Item>,
        links: &mut BTreeMap<(u64, u64), (PathBuf, String, i64)>,
        sync: bool,
    ) -> Result<()> {
        let dir = root.join(relative);
        let mut children = fs::read_dir(&dir)?.collect::<io::Result<Vec<_>>>()?;
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let path = relative.join(child.file_name());
            let meta = fs::symlink_metadata(child.path())?;
            let kind = meta.file_type();
            let mode = meta.permissions().mode() & 0o777;
            let item = if kind.is_dir() {
                walk(root, &path, entries, links, sync)?;
                Item::Directory(mode)
            } else if kind.is_file() {
                let id = (meta.dev(), meta.ino());
                let (first_link, sha256, bytes) = if let Some(observed) = links.get(&id) {
                    observed.clone()
                } else {
                    let mut file = File::open(child.path())?;
                    let (sha256, bytes) = digest::copy(&mut file, io::sink())?;
                    if sync {
                        file.sync_all()?;
                    }
                    let value = (path.clone(), sha256, bytes);
                    links.insert(id, value.clone());
                    value
                };
                Item::File {
                    mode,
                    sha256,
                    bytes,
                    first_link,
                }
            } else if kind.is_symlink() {
                let link = fs::read_link(child.path())?;
                validate_link(&path, &link, false)?;
                // Existing links must resolve within this private stage, not
                // through a chain of links into an external root.
                match child.path().canonicalize() {
                    Ok(real) if real.starts_with(root) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    _ => {
                        return Err(Error::msg(
                            "Capture root contains a non-local or unresolved symbolic link",
                        ));
                    }
                }
                Item::Link(link)
            } else {
                return Err(Error::msg(
                    "Capture root contains an unsupported filesystem entry",
                ));
            };
            entries.insert(path, item);
        }
        if sync {
            File::open(dir)?.sync_all()?;
        }
        Ok(())
    }
    let root = root.canonicalize()?;
    let mut entries = BTreeMap::new();
    walk(
        &root,
        Path::new(""),
        &mut entries,
        &mut BTreeMap::new(),
        sync,
    )?;
    Ok(entries)
}

struct RootStage {
    _stage: TempDir,
    root: PathBuf,
    target: PathBuf,
    inventory: BTreeMap<PathBuf, Item>,
    retained: bool,
}

impl RootStage {
    fn prepare(file: &File, target: PathBuf, marker: &str, site: Uuid) -> Result<Self> {
        validate_tar(file)?;
        let parent = target
            .parent()
            .ok_or_else(|| Error::msg("Restore target has no parent directory"))?;
        let stage = tempfile::Builder::new()
            .prefix(".achrix-restore-")
            .tempdir_in(parent)?;
        let root = stage.path().join("root");
        fs::create_dir(&root)?;
        // Root permissions belong to the destination deployment, not the
        // source archive. The enclosing stage remains private.
        let mut input = file;
        input.rewind()?;
        let mut archive = tar::Archive::new(MultiGzDecoder::new(input));
        archive.set_overwrite(false);
        archive.unpack(&root)?;
        let marker = root.join(marker);
        if !fs::symlink_metadata(&marker)?.is_file()
            || fs::read_to_string(marker)? != format!("{site}\n")
        {
            return Err(Error::msg(
                "Capture filesystem ownership marker differs from selected site",
            ));
        }
        fs::set_permissions(&root, fs::metadata(&target)?.permissions())?;
        let inventory = inventory(&root, true)?;
        Ok(Self {
            _stage: stage,
            root,
            target,
            inventory,
            retained: false,
        })
    }

    fn inspect_target(&mut self, committed: bool) -> Result<()> {
        if fs::read_dir(&self.target)?.next().transpose()?.is_none() {
            return Ok(());
        }
        if committed && inventory(&self.target, false)? == self.inventory {
            self.retained = true;
            return Ok(());
        }
        Err(Error::msg(format!(
            "Restore target root is not empty or differs from the exact committed capture: {}",
            self.target.display()
        )))
    }

    fn install(self) -> Result<()> {
        if self.retained {
            return Ok(());
        }
        if fs::read_dir(&self.target)?.next().transpose()?.is_some() {
            return Err(Error::msg(
                "Restore target root changed during the protected operation",
            ));
        }
        // The pre-provisioned target is empty and not registered or serving.
        // Same-filesystem rename publishes the complete root or none of it.
        // Never remove a mounted root or fall back to a partial copy.
        fs::rename(&self.root, &self.target).map_err(|e| Error::msg(format!(
            "Cannot install staged root at {}: {e}; correct the destination and retry the exact capture",
            self.target.display()
        )))?;
        File::open(self.target.parent().expect("validated parent"))?.sync_all()?;
        Ok(())
    }
}

struct Staged {
    manifest: Manifest,
    database: NamedTempFile,
    private: RootStage,
    publication: Option<RootStage>,
    _input: TempDir,
}

fn unpack_component(
    archive: &mut ZipArchive<&mut File>,
    manifest: &Manifest,
    name: &str,
    parent: &Path,
) -> Result<NamedTempFile> {
    // tempfile with a name is needed for pg_restore, which requires seekable
    // custom-archive input. Use the same private staging primitive for tar.
    let mut output = NamedTempFile::new_in(parent)?;
    let record = manifest
        .components
        .get(name)
        .ok_or_else(|| Error::msg("Capture component missing"))?;
    let (sha, size) = digest::copy(
        archive.by_name(name).map_err(zip_error)?,
        output.as_file_mut(),
    )?;
    if sha != record.sha256 || size != record.bytes {
        return Err(Error::msg(format!(
            "Capture component changed during restore admission: {name}"
        )));
    }
    output.as_file_mut().sync_all()?;
    Ok(output)
}

fn prepare(
    site: Uuid,
    installation: Uuid,
    bundle: PathBuf,
    expected: String,
    private: PathBuf,
    publication: Option<PathBuf>,
) -> Result<Staged> {
    let mut file = File::open(bundle)?;
    let (mut archive, manifest, _, _) = open_capture(&mut file, Some(&expected))?;
    if manifest.site != site || manifest.source_installation == installation {
        return Err(Error::msg(
            "Capture does not identify this site in an independent source installation",
        ));
    }
    if manifest.migrations != migrations::expected(Scope::Site(site)) {
        return Err(Error::msg(
            "Capture native migration history differs from this build; select a compatible build",
        ));
    }
    if manifest.components.contains_key(PUBLICATION) != publication.is_some() {
        return Err(Error::msg(
            "Destination publication root must match the captured site profile",
        ));
    }
    let input = tempfile::Builder::new()
        .prefix(".achrix-restore-input-")
        .tempdir_in(
            private
                .parent()
                .ok_or_else(|| Error::msg("Restore target has no parent"))?,
        )?;
    let database = unpack_component(&mut archive, &manifest, DATABASE, input.path())?;
    let private_bytes = unpack_component(&mut archive, &manifest, PRIVATE, input.path())?;
    let private = RootStage::prepare(private_bytes.as_file(), private, ".achrix-site-owner", site)?;
    drop(private_bytes);
    let publication = match publication {
        Some(target) => {
            let bytes = unpack_component(&mut archive, &manifest, PUBLICATION, input.path())?;
            Some(RootStage::prepare(
                bytes.as_file(),
                target,
                ".achrix-publication-owner",
                site,
            )?)
        }
        None => None,
    };
    Ok(Staged {
        manifest,
        database,
        private,
        publication,
        _input: input,
    })
}

fn checked(pg: &Postgres, mut command: Command, phase: &str) -> Result<()> {
    let mut diagnostic = tempfile::tempfile()?;
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(diagnostic.try_clone()?)
        .status()
        .map_err(|e| Error::msg(format!("Cannot start native {phase}: {e}")))?;
    if !status.success() {
        diagnostic.rewind()?;
        let mut raw = Vec::new();
        diagnostic.take(64 * 1024).read_to_end(&mut raw)?;
        return Err(Error::msg(format!(
            "Native {phase} failed ({status}): {}",
            pg.diagnostic(&raw)
        )));
    }
    Ok(())
}

/// Generate SQL only from the already verified trusted custom dump. The
/// native transaction commits the import AND exact destination receipt,
/// making a lost response distinguishable from an unapplied operation.
fn apply_database(pg: &Postgres, database: &Path, observed: &str, receipt: &str) -> Result<()> {
    pg.verify_query(TARGET_SQL, observed)?;
    let sql = NamedTempFile::new_in(database.parent().expect("private restore input directory"))?;
    let mut generate = Command::new("pg_restore");
    generate
        .args(["--no-owner", "--no-acl", "--exit-on-error", "--file"])
        .arg(sql.path())
        .arg(database);
    checked(pg, generate, "restore preparation")?;
    let mut apply = pg.command("psql");
    // Receipt is assembled only from typed UUIDs and verified hex SHA-256.
    // achrix_ownership is product-owned metadata, not transferred content.
    let marker = format!("COMMENT ON TABLE public.achrix_ownership IS '{receipt}'");
    apply
        .args([
            "-X",
            "--quiet",
            "--single-transaction",
            "--set=ON_ERROR_STOP=1",
            "--file",
        ])
        .arg(sql.path())
        .arg("--command")
        .arg(marker);
    checked(pg, apply, "restore transaction")
}

pub(crate) async fn restore(site: Uuid, bundle: PathBuf, expected: String) -> Result<String> {
    if expected.len() != 64
        || !expected
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(Error::msg("Expected the exact trusted capture SHA-256"));
    }
    let config = laravel::config();
    if config.get::<OfflineMaintenance>().is_none() {
        return Err(Error::msg(
            "Run restore directly through the protected offline host command",
        ));
    }
    let topology = config.section::<Topology>();
    let installation = topology.identity(Scope::Control);
    let scope = Scope::Site(site);
    // No existing registration or ingress is modified by this command.
    if catalog::find(&site.to_string()).await?.is_some() {
        return Err(Error::msg(
            "Restore target is already registered; retained site unchanged",
        ));
    }
    let private = topology.private_root(site, &config.app.public_path(""))?;
    let publication = topology.publication_root(site, &config.app.public_path(""))?;
    let receipt = format!(
        "{}{installation}:{site}:{expected}",
        ownership::RESTORE_RECEIPT_PREFIX
    );
    let database_receipt = format!("{receipt}:database");
    let verified_prefix = format!("{receipt}:verified:");
    let connection = db::connection(&scope.connection_name())?;
    let current = ownership::restore_receipt(&connection).await?;
    let committed = current.as_deref() == Some(database_receipt.as_str())
        || current
            .as_deref()
            .is_some_and(|value| value.starts_with(&verified_prefix));
    if committed {
        ownership::verify_ready(topology, scope).await?;
    } else {
        ownership::verify_empty_restore_target(&connection).await?;
    }
    let observed: String = connection
        .query(TARGET_SQL)
        .scalar()
        .await?
        .ok_or_else(|| Error::msg("Cannot observe destination PostgreSQL identity"))?;
    let pg = Postgres::new(topology.site_database_url(site)?)?;
    let expected_receipt = database_receipt.clone();
    let retained_receipt = current.clone();
    let completion_prefix = verified_prefix.clone();
    let (manifest, private, publication, pg, observed) =
        task::spawn_blocking(move || -> Result<_> {
            let mut staged = prepare(site, installation, bundle, expected, private, publication)?;
            let verified_receipt = format!(
                "{}{}",
                completion_prefix,
                staged
                    .manifest
                    .session_idle_minutes
                    .map(|minutes| minutes.to_string())
                    .unwrap_or_else(|| "inherit".into())
            );
            if retained_receipt.as_deref().is_some_and(|value| {
                value.starts_with(&completion_prefix) && value != verified_receipt
            }) {
                return Err(Error::msg(
                    "Destination restore configuration receipt differs from the trusted capture",
                ));
            }
            staged.private.inspect_target(committed)?;
            if let Some(publication) = &mut staged.publication {
                publication.inspect_target(committed)?;
            }
            if !committed {
                apply_database(&pg, staged.database.path(), &observed, &database_receipt)?;
            }
            Ok((
                staged.manifest,
                staged.private,
                staged.publication,
                pg,
                observed,
            ))
        })
        .await??;
    let verified_receipt = format!(
        "{}{}",
        verified_prefix,
        manifest
            .session_idle_minutes
            .map(|minutes| minutes.to_string())
            .unwrap_or_else(|| "inherit".into())
    );
    // Re-observe native transaction and retained history before publishing
    // either root. On interruption, the same capture can resume; unrelated
    // target data never qualifies as a committed retry.
    ownership::verify_ready(topology, scope).await?;
    let observed_receipt = ownership::restore_receipt(&connection).await?;
    if observed_receipt.as_deref() != Some(expected_receipt.as_str())
        && observed_receipt.as_deref() != Some(verified_receipt.as_str())
    {
        return Err(Error::msg(
            "Destination restore transaction receipt differs; inspect retained database before proceeding",
        ));
    }
    task::spawn_blocking(move || -> Result<()> {
        private.install()?;
        if let Some(publication) = publication {
            publication.install()?;
        }
        Ok(())
    })
    .await??;
    private_root::verify(topology, site)?;
    crate::media::maintenance::verify_capture(site).await?;
    crate::themes::store::verify_capture(site).await?;
    crate::publication::maintenance::verify_capture(site).await?;
    // Commit only the completion marker after both installed roots and
    // their owning references have been checked. The site is still not
    // registered. Reentry can reconstruct either phase without clobber.
    let marker = format!("COMMENT ON TABLE public.achrix_ownership IS '{verified_receipt}'");
    task::spawn_blocking(move || -> Result<()> {
        pg.verify_query(TARGET_SQL, &observed)?;
        let mut apply = pg.command("psql");
        apply
            .args(["-X", "--quiet", "--set=ON_ERROR_STOP=1", "--command"])
            .arg(marker);
        checked(&pg, apply, "restore verification receipt")
    })
    .await??;
    if ownership::restore_receipt(&connection).await?.as_deref() != Some(verified_receipt.as_str())
    {
        return Err(Error::msg(
            "Restore verification receipt is not confirmed; retry the exact capture",
        ));
    }
    let access = crate::accounts::inspect_initial_accounts(site, true).await?;
    let access = if matches!(
        access,
        crate::accounts::InitialAccountState::AdministratorObserved
    ) {
        "enabled administrator and credential observed (login not verified)"
    } else {
        "independent destination administrator recovery required before activation"
    };
    Ok(format!(
        "Independent site {} restored; original public address: {}; original management address: {}; administrator state: {}. No site registration, binding change, login proof or activation performed.",
        manifest.site, manifest.public_address, manifest.management_address, access
    ))
}
