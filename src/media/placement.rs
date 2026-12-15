// SPDX-License-Identifier: MPL-2.0
//! Independent, installation-owned POSIX Media pool and site namespace.
//! The Control placement is authoritative; configuration proposes initial
//! placement and defines available physical roots. No cross-site byte
//! reuse is inferred from shared physical placement.
use crate::{
    config::topology::{PoolPlacement, Scope, Topology, parse_id},
    sites::{catalog, private_root},
};
use laravel::{Error, Result, db};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const POOL_MARKER: &str = ".achrix-media-pool";
pub(crate) const SITE_MARKER: &str = ".achrix-media-owner";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    installation: Uuid,
    pool: Uuid,
    instance: Uuid,
    placement: String,
}

#[derive(Clone, Debug, Eq, PartialEq, db::FromRow)]
struct Assignment {
    pool: Option<String>,
    epoch: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, db::FromRow)]
struct Claim {
    instance: String,
    placement: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Target {
    pub root: PathBuf,
    pub pool: Option<Uuid>,
}

impl Target {
    pub fn external(&self) -> bool {
        self.pool.is_some()
    }
}

async fn assigned(control: &db::Connection, site: Uuid) -> Result<Option<Assignment>> {
    let site = site.to_string();
    db::query!(control, "SELECT pool_id::text AS pool,epoch FROM public.site_media_placements WHERE site_id={site}::uuid").select_one_as().await
}

async fn claimed(control: &db::Connection, pool: Uuid) -> Result<Option<Claim>> {
    let pool = pool.to_string();
    db::query!(control, "SELECT instance_id::text AS instance,placement FROM public.site_media_pools WHERE id={pool}::uuid").select_one_as().await
}

fn pool_root(topology: &Topology, pool: Uuid) -> Result<PathBuf> {
    topology.media_pool_root(pool, &laravel::config().app.public_path(""))
}

fn real_directory(path: &Path) -> Result<()> {
    if !fs::symlink_metadata(path)?.file_type().is_dir() || path.canonicalize()? != path {
        return Err(Error::msg("Invalid Media pool directory identity"));
    }
    Ok(())
}

fn read_marker(root: &Path, topology: &Topology, pool: Uuid) -> Result<Option<Marker>> {
    let path = root.join(POOL_MARKER);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => {
            let observed: Marker = serde_json::from_slice(&fs::read(path)?)?;
            if observed.installation != topology.identity(Scope::Control)
                || observed.pool != pool
                || observed.instance.is_nil()
                || observed.placement != topology.media_pool(pool)?.placement.key()
            {
                return Err(Error::msg(
                    "Media pool physical ownership or policy differs",
                ));
            }
            Ok(Some(observed))
        }
        Ok(_) => Err(Error::msg("Invalid Media pool ownership marker")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn write_marker(root: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut pending = tempfile::NamedTempFile::new_in(root)?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    pending
        .persist_noclobber(root.join(name))
        .map_err(|e| Error::msg(format!("Cannot commit Media ownership marker: {}", e.error)))?
        .sync_all()?;
    File::open(root)?.sync_all()?;
    Ok(())
}

fn prepare_pool(topology: &Topology, pool: Uuid, root: &Path) -> Result<Marker> {
    real_directory(root)?;
    // Serialize competing initial claims without modifying unrelated files.
    let directory = File::open(root)?;
    directory.lock()?;
    if let Some(marker) = read_marker(root, topology, pool)? {
        File::open(root.join(POOL_MARKER))?.sync_all()?;
        directory.sync_all()?;
        return Ok(marker);
    }
    if fs::read_dir(root)?.next().transpose()?.is_some() {
        return Err(Error::msg(
            "Unowned nonempty Media pool; inspect retained files before adoption",
        ));
    }
    let marker = Marker {
        installation: topology.identity(Scope::Control),
        pool,
        instance: Uuid::new_v4(),
        placement: topology.media_pool(pool)?.placement.key().into(),
    };
    write_marker(root, POOL_MARKER, &serde_json::to_vec(&marker)?)?;
    Ok(marker)
}

fn verify_claim(marker: &Marker, claim: &Claim) -> Result<()> {
    if marker.instance.to_string() != claim.instance || marker.placement != claim.placement {
        return Err(Error::msg(
            "Media pool physical ownership instance differs from retained Control claim",
        ));
    }
    Ok(())
}

fn namespace(root: &Path, site: Uuid) -> PathBuf {
    root.join("sites").join(site.to_string())
}

fn check_namespace(root: &Path, site: Uuid, verify: bool) -> Result<()> {
    real_directory(
        root.parent()
            .ok_or_else(|| Error::msg("Missing Media namespace parent"))?,
    )?;
    real_directory(root)?;
    let path = root.join(SITE_MARKER);
    match fs::symlink_metadata(&path) {
        Ok(meta)
            if meta.file_type().is_file() && fs::read_to_string(&path)? == format!("{site}\n") =>
        {
            Ok(())
        }
        Ok(_) => Err(Error::msg("Media namespace belongs to another identity")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !verify => {
            if fs::read_dir(root)?.next().transpose()?.is_some() {
                return Err(Error::msg(
                    "Unowned nonempty Media namespace; inspect retained files before adoption",
                ));
            }
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn ensure_directory(path: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => File::open(path.parent().expect("owned parent"))?.sync_all()?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    real_directory(path)
}

async fn proposed_or_retained(
    control: &db::Connection,
    topology: &Topology,
    site: Uuid,
) -> Result<Option<Uuid>> {
    match assigned(control, site).await? {
        Some(placement) => placement.pool.as_deref().map(parse_id).transpose(),
        None => {
            if catalog::find(&site.to_string()).await?.is_some() {
                return Err(Error::msg(
                    "Registered site has no retained Media placement",
                ));
            }
            topology.proposed_media_pool(site)
        }
    }
}

/// Read-only target review, including a never-prepared pool/namespace.
/// The plan binds the chosen logical pool and canonical path; an existing
/// physical instance is checked against its separately retained claim.
pub(crate) async fn target(topology: &Topology, site: Uuid) -> Result<Target> {
    let control = db::connection("control")?;
    let pool = proposed_or_retained(&control, topology, site).await?;
    let Some(pool) = pool else {
        return Ok(Target {
            root: topology.private_root(site, &laravel::config().app.public_path(""))?,
            pool: None,
        });
    };
    let root = pool_root(topology, pool)?;
    real_directory(&root)?;
    let retained = claimed(&control, pool).await?;
    let marker = read_marker(&root, topology, pool)?;
    match (&retained, &marker) {
        (Some(claim), Some(marker)) => verify_claim(marker, claim)?,
        (Some(_), None) => {
            return Err(Error::msg(
                "Retained Media pool ownership marker is missing",
            ));
        }
        (None, None) if fs::read_dir(&root)?.next().transpose()?.is_some() => {
            return Err(Error::msg(
                "Unowned nonempty Media pool; inspect retained files before adoption",
            ));
        }
        _ => {}
    }
    if topology.media_pool(pool)?.placement == PoolPlacement::Dedicated {
        let key = site.to_string();
        let pool_id = pool.to_string();
        if db::query!(control, "SELECT EXISTS(SELECT 1 FROM public.site_media_placements WHERE pool_id={pool_id}::uuid AND site_id<>{key}::uuid)").scalar::<bool>().await? == Some(true) {
            return Err(Error::msg("Dedicated Media pool is retained by another site"));
        }
    }
    let path = namespace(&root, site);
    let parent = path.parent().expect("site namespace parent");
    if fs::symlink_metadata(parent).is_ok() {
        real_directory(parent)?;
    }
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            real_directory(&path)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(Target {
        root: path,
        pool: Some(pool),
    })
}

/// Retain the physical pool/initial site assignment before a separate
/// enrollment or import commits. The reservation does not register a
/// site or create any site-owned namespace files.
pub(crate) async fn reserve(topology: &Topology, site: Uuid) -> Result<Target> {
    let control = db::connection("control")?;
    control.transaction(async |tx| {
        tx.query("SELECT singleton FROM public.achrix_ownership WHERE singleton FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(|| Error::msg("Missing Control ownership"))?;
        let target = target(topology, site).await?;
        if let Some(pool) = target.pool {
            let root = pool_root(topology, pool)?;
            let marker = prepare_pool(topology, pool, &root)?;
            let pool_id = pool.to_string();
            let instance = marker.instance.to_string(); let policy = &marker.placement;
            db::query!(tx, "INSERT INTO public.site_media_pools(id,instance_id,placement) VALUES ({pool_id}::uuid,{instance}::uuid,{policy}) ON CONFLICT(id) DO NOTHING").statement().await?;
            verify_claim(&marker, &claimed(&control, pool).await?.ok_or_else(|| Error::msg("Media pool claim missing"))?)?;
        }
        let key = site.to_string();
        let pool = target.pool.map(|id| id.to_string());
        db::query!(tx, "INSERT INTO public.site_media_placements(site_id,pool_id,epoch) VALUES ({key}::uuid,{pool}::uuid,1) ON CONFLICT(site_id) DO NOTHING").statement().await?;
        let observed = assigned(&control, site).await?.ok_or_else(|| Error::msg("Media placement reservation missing"))?;
        if observed.pool != pool { return Err(Error::msg("Effective Media placement changed during reservation")); }
        Ok(target)
    }).await
}

/// Initial registration claims a namespace only after native enrollment
/// receipt checks. Restore uses an empty namespace until verified install.
pub(crate) async fn prepare_namespace(
    topology: &Topology,
    site: Uuid,
    claim: bool,
) -> Result<Target> {
    let control = db::connection("control")?;
    let target = target(topology, site).await?;
    if assigned(&control, site).await?.is_none() {
        return Err(Error::msg(
            "Media placement must be retained before namespace preparation",
        ));
    }
    if let Some(pool) = target.pool {
        let root = pool_root(topology, pool)?;
        let marker = read_marker(&root, topology, pool)?
            .ok_or_else(|| Error::msg("Missing Media pool ownership marker"))?;
        verify_claim(
            &marker,
            &claimed(&control, pool)
                .await?
                .ok_or_else(|| Error::msg("Media pool claim missing"))?,
        )?;
        ensure_directory(&root.join("sites"))?;
        ensure_directory(&target.root)?;
        check_namespace(&target.root, site, false)?;
        if claim && !target.root.join(SITE_MARKER).exists() {
            write_marker(&target.root, SITE_MARKER, format!("{site}\n").as_bytes())?;
        }
    }
    Ok(target)
}

#[derive(db::FromRow)]
struct Effective {
    pool: Option<String>,
    instance: Option<String>,
    placement: Option<String>,
    dedicated_conflict: bool,
}

pub(crate) async fn root(site: Uuid) -> Result<PathBuf> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let control = db::connection("control")?;
    let key = site.to_string();
    // Resolve the committed Media authority once per operation. Do not
    // query sibling databases or retain an unvalidated placement cache.
    let effective: Effective = db::query!(control,
        "SELECT a.pool_id::text AS pool,p.instance_id::text AS instance,p.placement,coalesce(p.placement='dedicated' AND EXISTS(SELECT 1 FROM public.site_media_placements b WHERE b.pool_id=a.pool_id AND b.site_id<>a.site_id),false) AS dedicated_conflict FROM public.site_media_placements a LEFT JOIN public.site_media_pools p ON p.id=a.pool_id WHERE a.site_id={key}::uuid")
        .select_one_as().await?.ok_or_else(|| Error::msg("Site has no retained Media placement"))?;
    if let Some(pool) = effective.pool {
        if effective.dedicated_conflict {
            return Err(Error::msg(
                "Dedicated Media pool is retained by another site",
            ));
        }
        let pool = parse_id(&pool)?;
        let root = pool_root(topology, pool)?;
        let marker = read_marker(&root, topology, pool)?
            .ok_or_else(|| Error::msg("Missing Media pool ownership marker"))?;
        let claim = Claim {
            instance: effective
                .instance
                .ok_or_else(|| Error::msg("Missing retained Media pool claim"))?,
            placement: effective
                .placement
                .ok_or_else(|| Error::msg("Missing retained Media pool policy"))?,
        };
        verify_claim(&marker, &claim)?;
        let path = namespace(&root, site);
        check_namespace(&path, site, true)?;
        Ok(path)
    } else {
        private_root::verify(topology, site)?;
        topology.private_root(site, &config.app.public_path(""))
    }
}
