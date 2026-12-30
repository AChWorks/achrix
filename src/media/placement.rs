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
    reuse_domain: Option<Uuid>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, db::FromRow)]
struct Assignment {
    pool: Option<String>,
    epoch: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, db::FromRow)]
struct Claim {
    instance: String,
    placement: String,
    reuse_domain: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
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
    db::query!(control, "SELECT instance_id::text AS instance,placement,reuse_domain::text AS reuse_domain FROM public.site_media_pools WHERE id={pool}::uuid").select_one_as().await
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
                || observed.reuse_domain != topology.media_pool(pool)?.reuse_domain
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

fn prepare_pool(
    topology: &Topology,
    pool: Uuid,
    root: &Path,
    new_instance: Option<Uuid>,
) -> Result<Marker> {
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
        instance: new_instance.unwrap_or_else(Uuid::new_v4),
        placement: topology.media_pool(pool)?.placement.key().into(),
        reuse_domain: topology.media_pool(pool)?.reuse_domain,
    };
    write_marker(root, POOL_MARKER, &serde_json::to_vec(&marker)?)?;
    Ok(marker)
}

fn verify_claim(marker: &Marker, claim: &Claim) -> Result<()> {
    if marker.instance.to_string() != claim.instance
        || marker.placement != claim.placement
        || marker.reuse_domain.map(|id| id.to_string()) != claim.reuse_domain
    {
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

/// Registration cannot adopt an unrelated directory. Restore has its
/// own admission for a partially materialized bundle.
pub(crate) async fn registration_target(topology: &Topology, site: Uuid) -> Result<Target> {
    let destination = target(topology, site).await?;
    if destination.external() && destination.root.try_exists()? {
        check_namespace(&destination.root, site, false).map_err(|_| laravel::abort(409))?;
    }
    Ok(destination)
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
    verify_available(&control, topology, pool, site).await?;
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

/// Distinguish a proposed destination from an identical-looking
/// reservation already committed by an interrupted restore.
pub(crate) async fn reservation_state(
    topology: &Topology,
    site: Uuid,
    target: &Target,
) -> Result<String> {
    let control = db::connection("control")?;
    let assignment = assigned(&control, site).await?;
    let external = if let Some(pool) = target.pool {
        let root = pool_root(topology, pool)?;
        Some((
            claimed(&control, pool).await?,
            read_marker(&root, topology, pool)?,
            root.join("sites").try_exists()?,
            target.root.try_exists()?,
        ))
    } else {
        None
    };
    Ok(crate::digest::bytes(&serde_json::to_vec(&(
        assignment, external,
    ))?))
}

/// Retain the physical pool/initial site assignment before a separate
/// enrollment or import commits. The reservation does not register a
/// site or create any site-owned namespace files.
pub(crate) async fn reserve(
    topology: &Topology,
    site: Uuid,
    control_actor: Option<&crate::accounts::Principal>,
) -> Result<Target> {
    let control = db::connection("control")?;
    control.transaction(async |tx| {
        tx.query("SELECT singleton FROM public.achrix_ownership WHERE singleton FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(|| Error::msg("Missing Control ownership"))?;
        if let Some(actor) = control_actor {
            crate::admin::onboarding::authorize(actor).await?;
        }
        let target = if control_actor.is_some(){registration_target(topology,site).await?}else{target(topology,site).await?};
        if let Some(pool) = target.pool {
            let root = pool_root(topology, pool)?;
            let marker = prepare_pool(topology, pool, &root, None)?;
            let pool_id = pool.to_string();
            let instance = marker.instance.to_string(); let policy = &marker.placement;
            let domain = marker.reuse_domain.map(|id| id.to_string());
            db::query!(tx, "INSERT INTO public.site_media_pools(id,instance_id,placement,reuse_domain) VALUES ({pool_id}::uuid,{instance}::uuid,{policy},{domain}::uuid) ON CONFLICT(id) DO NOTHING").statement().await?;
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
    reuse_domain: Option<String>,
    dedicated_conflict: bool,
}

pub(super) struct Location {
    pub root: PathBuf,
    pub reuse: Option<super::objects::Domain>,
}

pub(crate) async fn root(site: Uuid) -> Result<PathBuf> {
    Ok(location(site).await?.root)
}

pub(super) async fn location(site: Uuid) -> Result<Location> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let control = db::connection("control")?;
    let key = site.to_string();
    // Resolve the committed Media authority once per operation. Do not
    // query sibling databases or retain an unvalidated placement cache.
    let effective: Effective = db::query!(control,
        "SELECT a.pool_id::text AS pool,p.instance_id::text AS instance,p.placement,p.reuse_domain::text AS reuse_domain,coalesce(p.placement='dedicated' AND EXISTS(SELECT 1 FROM public.site_media_placements b WHERE b.pool_id=a.pool_id AND b.site_id<>a.site_id UNION ALL SELECT 1 FROM public.site_placement_moves m WHERE m.source_media_epoch IS NOT NULL AND m.site_id<>a.site_id AND (m.source_media_pool_id=a.pool_id OR m.target_media_pool_id=a.pool_id)),false) AS dedicated_conflict FROM public.site_media_placements a LEFT JOIN public.site_media_pools p ON p.id=a.pool_id WHERE a.site_id={key}::uuid")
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
            reuse_domain: effective.reuse_domain,
        };
        verify_claim(&marker, &claim)?;
        let path = namespace(&root, site);
        check_namespace(&path, site, true)?;
        Ok(Location {
            root: path,
            reuse: marker
                .reuse_domain
                .map(|domain| super::objects::Domain::new(root, domain, site)),
        })
    } else {
        private_root::verify(topology, site)?;
        Ok(Location {
            root: topology.private_root(site, &config.app.public_path(""))?,
            reuse: None,
        })
    }
}

/// A former dedicated namespace remains a claim even after cutover.
/// Both pending and committed intents protect the retained physical source.
async fn verify_available(
    control: &db::Connection,
    topology: &Topology,
    pool: Uuid,
    site: Uuid,
) -> Result<()> {
    if topology.media_pool(pool)?.placement == PoolPlacement::Dedicated {
        let pool = pool.to_string();
        let site = site.to_string();
        if db::query!(control, "SELECT EXISTS(SELECT 1 FROM public.site_media_placements WHERE pool_id={pool}::uuid AND site_id<>{site}::uuid UNION ALL SELECT 1 FROM public.site_placement_moves WHERE source_media_epoch IS NOT NULL AND site_id<>{site}::uuid AND (source_media_pool_id={pool}::uuid OR target_media_pool_id={pool}::uuid))").scalar::<bool>().await? == Some(true) {
            return Err(Error::msg("Dedicated Media pool is retained by another site"));
        }
    }
    Ok(())
}

/// Reviewed selected component, independent of the DB placement. Physical
/// identity and policy (including a proposed first-use instance) are part
/// of the exact review, not inferred from a pathname or a content digest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct MovePlan {
    pub source: Target,
    pub target: Target,
    pub source_epoch: i64,
    pub target_epoch: i64,
    pub source_instance: Option<String>,
    pub target_instance: Option<String>,
    source_policy: Option<String>,
    target_policy: Option<String>,
    source_domain: Option<String>,
    target_domain: Option<String>,
}

pub(crate) async fn review_move(
    topology: &Topology,
    site: Uuid,
    target_pool: Option<Uuid>,
    operation: Uuid,
    retained: bool,
) -> Result<MovePlan> {
    let control = db::connection("control")?;
    let assignment = assigned(&control, site)
        .await?
        .ok_or_else(|| Error::msg("Site has no retained Media placement"))?;
    let source_pool = assignment.pool.as_deref().map(parse_id).transpose()?;
    if source_pool == target_pool {
        return Err(Error::msg(
            "Media move target is already the effective placement",
        ));
    }
    let key = site.to_string();
    let target_key = target_pool.map(|p| p.to_string());
    if db::query!(control, "SELECT EXISTS(SELECT 1 FROM public.site_placement_moves WHERE site_id={key}::uuid AND committed AND source_media_epoch IS NOT NULL AND source_media_pool_id IS NOT DISTINCT FROM {target_key}::uuid)").scalar::<bool>().await? == Some(true) {
        return Err(Error::msg("Media move target retains a former source; no files will be overwritten"));
    }
    let source_root = root(site).await?;
    let source_claim = match source_pool {
        Some(pool) => Some(
            claimed(&control, pool)
                .await?
                .ok_or_else(|| Error::msg("Missing retained source Media claim"))?,
        ),
        None => None,
    };
    let (target_root, target_claim) = if let Some(pool) = target_pool {
        verify_available(&control, topology, pool, site).await?;
        let pool_path = pool_root(topology, pool)?;
        real_directory(&pool_path)?;
        let claim = claimed(&control, pool).await?;
        let marker = read_marker(&pool_path, topology, pool)?;
        let target_claim = match (claim, marker) {
            (Some(claim), Some(marker)) => {
                verify_claim(&marker, &claim)?;
                claim
            }
            (Some(_), None) => {
                return Err(Error::msg(
                    "Retained Media pool ownership marker is missing",
                ));
            }
            (None, Some(marker)) => Claim {
                instance: marker.instance.to_string(),
                placement: marker.placement,
                reuse_domain: marker.reuse_domain.map(|id| id.to_string()),
            },
            (None, None) => {
                if fs::read_dir(&pool_path)?.next().transpose()?.is_some() {
                    return Err(Error::msg("Unowned nonempty Media pool"));
                }
                // A first-use reviewed instance is reproducible if its
                // physical marker commits before the Control intent.
                Claim {
                    instance: operation.to_string(),
                    placement: topology.media_pool(pool)?.placement.key().into(),
                    reuse_domain: topology
                        .media_pool(pool)?
                        .reuse_domain
                        .map(|id| id.to_string()),
                }
            }
        };
        let path = namespace(&pool_path, site);
        match fs::symlink_metadata(path.parent().expect("namespace parent")) {
            Ok(_) => real_directory(path.parent().expect("namespace parent"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                real_directory(&path)?;
                if !retained && fs::read_dir(&path)?.next().transpose()?.is_some() {
                    return Err(Error::msg("Media move target namespace is not empty"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        (path, Some(target_claim))
    } else {
        private_root::verify(topology, site)?;
        let path = topology.private_root(site, &laravel::config().app.public_path(""))?;
        if !retained {
            for name in ["media", ".achrix-media.lock"] {
                match fs::symlink_metadata(path.join(name)) {
                    Ok(_) => {
                        return Err(Error::msg(
                            "Media move target private root retains Media entries",
                        ));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        (path, None)
    };
    Ok(MovePlan {
        source: Target {
            root: source_root,
            pool: source_pool,
        },
        target: Target {
            root: target_root,
            pool: target_pool,
        },
        source_epoch: assignment.epoch,
        target_epoch: assignment
            .epoch
            .checked_add(1)
            .ok_or_else(|| Error::msg("Media placement epoch exceeds addressable history"))?,
        source_instance: source_claim.as_ref().map(|c| c.instance.clone()),
        target_instance: target_claim.as_ref().map(|c| c.instance.clone()),
        source_policy: source_claim.as_ref().map(|c| c.placement.clone()),
        target_policy: target_claim.as_ref().map(|c| c.placement.clone()),
        source_domain: source_claim.and_then(|c| c.reuse_domain),
        target_domain: target_claim.and_then(|c| c.reuse_domain),
    })
}

/// Called under the same short Control ownership transaction as the
/// durable combined intent. Never reserve a logical namespace for a sibling.
pub(crate) async fn reserve_move(
    tx: &mut db::Transaction<'_>,
    control: &db::Connection,
    topology: &Topology,
    site: Uuid,
    plan: &MovePlan,
) -> Result<()> {
    let observed = assigned(control, site)
        .await?
        .ok_or_else(|| Error::msg("Missing source Media placement"))?;
    if observed.pool != plan.source.pool.map(|p| p.to_string())
        || observed.epoch != plan.source_epoch
    {
        return Err(Error::msg("Effective source Media placement changed"));
    }
    if let Some(pool) = plan.target.pool {
        verify_available(control, topology, pool, site).await?;
        let instance = plan
            .target_instance
            .as_deref()
            .ok_or_else(|| Error::msg("Missing reviewed Media instance"))?;
        let marker = prepare_pool(
            topology,
            pool,
            &pool_root(topology, pool)?,
            Some(parse_id(instance)?),
        )?;
        let pool_id = pool.to_string();
        let policy = &marker.placement;
        let domain = marker.reuse_domain.map(|id| id.to_string());
        if marker.instance.to_string() != instance
            || plan.target_policy.as_deref() != Some(policy)
            || domain != plan.target_domain
        {
            return Err(Error::msg(
                "Reviewed Media target physical identity changed",
            ));
        }
        db::query!(tx, "INSERT INTO public.site_media_pools(id,instance_id,placement,reuse_domain) VALUES ({pool_id}::uuid,{instance}::uuid,{policy},{domain}::uuid) ON CONFLICT(id) DO NOTHING").statement().await?;
        verify_claim(
            &marker,
            &claimed(control, pool)
                .await?
                .ok_or_else(|| Error::msg("Media target pool claim missing"))?,
        )?;
    }
    Ok(())
}

/// The intent already owns the target. For an external pool the atomic
/// staged installation replaces only an empty selected-site namespace.
pub(crate) fn prepare_move_namespace(
    topology: &Topology,
    site: Uuid,
    plan: &MovePlan,
) -> Result<()> {
    if let Some(pool) = plan.target.pool {
        let pool_path = pool_root(topology, pool)?;
        real_directory(&pool_path)?;
        let marker = read_marker(&pool_path, topology, pool)?
            .ok_or_else(|| Error::msg("Missing Media move target marker"))?;
        if plan.target_instance.as_deref() != Some(marker.instance.to_string().as_str())
            || plan.target_policy.as_deref() != Some(&marker.placement)
            || plan.target_domain != marker.reuse_domain.map(|id| id.to_string())
        {
            return Err(Error::msg("Media move target physical identity changed"));
        }
        ensure_directory(&pool_path.join("sites"))?;
        let path = namespace(&pool_path, site);
        if path != plan.target.root {
            return Err(Error::msg("Media move target path changed"));
        }
        ensure_directory(&path)?;
    } else {
        private_root::verify(topology, site)?;
    }
    Ok(())
}

pub(crate) async fn commit_move(
    tx: &mut db::Transaction<'_>,
    site: Uuid,
    plan: &MovePlan,
) -> Result<()> {
    let key = site.to_string();
    let source = plan.source.pool.map(|p| p.to_string());
    let target = plan.target.pool.map(|p| p.to_string());
    let old_epoch = plan.source_epoch;
    let new_epoch = plan.target_epoch;
    if db::query!(tx, "UPDATE public.site_media_placements SET pool_id={target}::uuid,epoch={new_epoch} WHERE site_id={key}::uuid AND pool_id IS NOT DISTINCT FROM {source}::uuid AND epoch={old_epoch} RETURNING epoch").scalar::<i64>().await? != Some(new_epoch) {
        return Err(Error::msg("Effective source Media assignment changed before cutover"));
    }
    Ok(())
}

/// Explicit pool maintenance does not resolve or inspect sibling DBs.
/// The retained physical claim and explicit compatibility policy own
/// the canonical object namespace.
pub(super) async fn pool_domain(pool: Uuid) -> Result<Option<(PathBuf, Uuid)>> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let control = db::connection("control")?;
    let root = pool_root(topology, pool)?;
    let claim = claimed(&control, pool)
        .await?
        .ok_or_else(|| Error::msg("Missing retained Media pool claim"))?;
    let marker = read_marker(&root, topology, pool)?
        .ok_or_else(|| Error::msg("Missing Media pool ownership marker"))?;
    verify_claim(&marker, &claim)?;
    Ok(marker.reuse_domain.map(|domain| (root, domain)))
}
