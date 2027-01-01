// SPDX-License-Identifier: MPL-2.0
//! The source row is the durable unit of work. A crash leaves its request
//! intact. Only replace the complete derived set after verifying the request.
use super::*;
use crate::accounts::oauth::SiteAccess;
use schemars::JsonSchema;
use std::{collections::VecDeque, sync::Mutex};
use tokio::sync::Notify;

// Describe portable JSON numbers to OpenAPI and MCP clients. Rust integer
// format names are not standard JSON Schema validation keywords.
fn quality_schema(schema: &mut schemars::Schema) {
    schema.remove("format");
    schema.insert("minimum".into(), serde_json::json!(1));
    schema.insert("maximum".into(), serde_json::json!(100));
}
fn widths_schema(schema: &mut schemars::Schema) {
    schema.insert(
        "items".into(),
        serde_json::json!({"type":"integer","minimum":1,"maximum":i32::MAX}),
    );
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    /// Candidate pixel widths. The original width is automatic.
    #[schemars(transform = widths_schema)]
    widths: Vec<u32>,
    /// 1–100 or null to omit WebP.
    #[schemars(transform = quality_schema)]
    webp_quality: Option<u8>,
    /// 1–100 or null to omit AVIF.
    #[schemars(transform = quality_schema)]
    avif_quality: Option<u8>,
}
impl Default for Profile {
    fn default() -> Self {
        Self {
            widths: vec![320, 640, 960, 1280, 1920],
            webp_quality: Some(82),
            avif_quality: Some(70),
        }
    }
}
impl Profile {
    fn normalize(mut self) -> Result<Self> {
        if self.widths.iter().any(|&w| w == 0 || w > i32::MAX as u32)
            || [self.webp_quality, self.avif_quality]
                .into_iter()
                .flatten()
                .any(|v| !(1..=100).contains(&v))
        {
            return Err(editorial::invalid("invalid_media_profile"));
        }
        self.widths.sort_unstable();
        self.widths.dedup();
        Ok(self)
    }
}
#[derive(Debug, Serialize, JsonSchema, Default, db::FromRow)]
pub(crate) struct ProfileView {
    revision: Option<String>,
    #[db(json)]
    profile: Profile,
}
async fn current(conn: &db::Connection) -> Result<ProfileView> {
    Ok(conn
        .query("SELECT revision::text AS revision, profile FROM media_settings")
        .select_one_as()
        .await?
        .unwrap_or_default())
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProfileRead {}
impl ProfileRead {
    pub(crate) async fn handle(actor: &Principal, site: Uuid) -> Result<ProfileView> {
        accounts::read_site(actor, site, SiteCapability::ManageSettings, async |conn| {
            current(conn).await
        })
        .await
    }
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<ProfileView> {
        let (actor, site) = a.target_actor();
        Self::handle(actor, site).await
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProfileWrite {
    /// Copy revision from media_profile. Use null if the site has no saved profile.
    expected_revision: Option<String>,
    /// Complete settings for future image processing. Use media_regenerate for existing sources.
    profile: Profile,
}
impl ProfileWrite {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<ProfileView> {
        let (actor, site) = a.target_actor();
        self.handle(actor, site).await
    }
    pub(crate) async fn handle(self, actor: &Principal, site: Uuid) -> Result<ProfileView> {
        accounts::authorize_site(actor, site, SiteCapability::ManageSettings).await?;
        let profile = self.profile.normalize()?;
        let settings = serde_json::to_value(&profile)?;
        accounts::site_connection(site).await?.transaction(async |conn,tx|{
            accounts::admit_site_mutation(actor,site,SiteCapability::ManageSettings).await?;
            let old=current(conn).await?;
            if old.profile==profile {return Ok(old);}
            if old.revision!=self.expected_revision {return Err(laravel::abort_with(409,"media_profile_conflict"))}
            db::query!(tx,"INSERT INTO media_settings(revision,profile) VALUES(gen_random_uuid(),{settings}::jsonb) ON CONFLICT(site_id) DO UPDATE SET revision=EXCLUDED.revision, profile=EXCLUDED.profile").statement().await?;
            current(conn).await
        }).await
    }
}

// Wake-up hint inside the site-owned Media tree. It moves with the data.
// The site row stays authoritative. Writers set the hint before committing
// their request and clear it only under the same site mutation fence, after
// observing an empty queue. A rollback can leave a harmless extra wake-up.
const PENDING: &str = "media/.optimization-pending";

fn has_hint(root: &Path) -> Result<bool> {
    let path = root.join(PENDING);
    match fs::symlink_metadata(&path) {
        Ok(meta)
            if meta.file_type().is_file() && meta.len() == 0 && path.canonicalize()? == path =>
        {
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err(Error::msg("Invalid Media optimization marker")),
    }
}

pub(super) fn mark(root: &Path) -> Result<()> {
    let path = root.join(PENDING);
    if root.join("media").canonicalize()? != root.join("media") {
        return Err(Error::msg("Invalid Media marker root"));
    }
    // A previous attempt may have stopped between creation and fsync.
    let marker = if has_hint(root)? {
        File::open(&path)?
    } else {
        File::create_new(&path)?
    };
    marker.sync_all()?;
    sync_ancestors(root, &path)
}

pub(crate) async fn regenerate(
    actor: &Principal,
    site: Uuid,
    media: &str,
    revision: &str,
) -> Result<MediaItem> {
    let media = id(media)?;
    let revision = id(revision)?;
    let value = prepare(actor, site, &media, &revision).await?;
    if value.width.is_none() || value.format == "svg" {
        return Ok(value);
    }
    // Explicit retry repairs a lost hint even for an existing request.
    // COALESCE keeps any in-flight generation identity.
    let result=accounts::site_connection(site).await?.transaction(async |conn,tx|{
        accounts::admit_site_mutation(actor,site,SiteCapability::ManageMedia).await?;
        mark(&root(site).await?)?;
        db::query!(tx,"UPDATE media_sources SET optimization_request=COALESCE(optimization_request,gen_random_uuid()),optimization_failed=false
            WHERE id={revision}::uuid AND media_id={media}::uuid").statement().await?;
        item(conn,&media,&revision).await
    }).await?;
    wake(site);
    Ok(result)
}

// A signal is only a hint. Startup replays pending requests once per enabled
// site. Idle installations never poll every site pool for new uploads.
static SITES: Mutex<VecDeque<Uuid>> = Mutex::new(VecDeque::new());
static WAKE: Notify = Notify::const_new();
pub(super) fn wake(site: Uuid) {
    let mut q = SITES.lock().expect("media queue");
    if !q.contains(&site) {
        q.push_back(site);
        WAKE.notify_one();
    }
}
pub(crate) fn start() {
    std::mem::drop(task::spawn(async {
        use laravel::time::ToSpan;
        loop {
            if let Ok(sites) = catalog::all().await {
                for s in sites.into_iter().filter(|s| s.enabled) {
                    if let Ok(site) = parse_id(&s.id) {
                        wake(site)
                    }
                }
                break;
            }
            task::sleep(5.seconds()).await;
        }
        loop {
            let next = SITES.lock().expect("media queue").pop_front();
            let Some(site) = next else {
                WAKE.notified().await;
                continue;
            };
            match tick(site).await {
                Ok(true) => wake(site),
                Ok(false) => {}
                Err(_) => {
                    eprintln!("Media queue temporarily unavailable: site={site}");
                    std::mem::drop(task::spawn(async move {
                        task::sleep(30.seconds()).await;
                        wake(site)
                    }));
                }
            }
        }
    }));
}

#[derive(db::FromRow)]
struct Pending {
    source: String,
    request: String,
    format: String,
    digest: String,
    byte_count: i64,
}
#[derive(db::FromRow)]
struct Encoded {
    format: String,
    width: i32,
    height: i32,
    digest: String,
    byte_count: i64,
}
impl Encoded {
    fn key(&self, source: &str) -> Result<PathBuf> {
        representation_key(source, &self.format, &self.digest)
    }
    fn representation(self, root: &Path, source: &str) -> Result<Representation> {
        Ok(Representation {
            path: verified_file(root, &self.key(source)?)?,
            format: format(&self.format)?.name(),
            mime: format(&self.format)?.mime(),
            digest: self.digest,
            width: self.width,
            height: self.height,
            byte_count: self.byte_count,
        })
    }
}
struct Candidate {
    info: Encoded,
    staged: PathBuf,
}
fn generate(
    input: &Path,
    stage: &Stage,
    job: &Pending,
    profile: &Profile,
) -> Result<Vec<Candidate>> {
    if digest_file(input)? != (job.digest.clone(), job.byte_count) {
        return Err(Error::msg("Invalid Media fallback bytes"));
    }
    let output: Vec<codec::Variant> = codec::variants(
        input,
        format(&job.format)?,
        &profile.widths,
        profile.webp_quality,
        profile.avif_quality,
        stage.path(),
    )
    .map_err(|_| Error::msg("Cannot generate responsive image set"))?;
    output
        .into_iter()
        .map(|v| {
            let (digest, byte_count) = digest_file(&v.path)?;
            Ok(Candidate {
                staged: v.path,
                info: Encoded {
                    format: v.format.name().to_owned(),
                    width: i32::try_from(v.width).map_err(|_| Error::msg("Invalid Media width"))?,
                    height: i32::try_from(v.height)
                        .map_err(|_| Error::msg("Invalid Media height"))?,
                    digest,
                    byte_count,
                },
            })
        })
        .collect()
}
// Reuse a different source only after matching its exact clean bytes, encoder
// profile and metadata in this site. The staging lease also protects reused files.
async fn reusable(
    conn: &db::Connection,
    job: &Pending,
    profile: &serde_json::Value,
) -> Result<Option<(String, Vec<Encoded>)>> {
    let Pending {
        source,
        digest,
        format,
        byte_count,
        ..
    } = job;
    let id=db::query!(conn,"SELECT r.source_id::text FROM media_representations r JOIN media_sources s ON s.id=r.source_id
        WHERE r.profile={REPRESENTATION_PROFILE} AND r.digest={digest} AND r.byte_count={byte_count} AND r.format={format}
        AND r.source_id<>{source}::uuid AND s.optimized_for={profile}::jsonb AND s.optimization_request IS NULL AND NOT s.optimization_failed LIMIT 1")
        .scalar::<String>().await?;
    let Some(id) = id else { return Ok(None) };
    let rows = db::query!(
        conn,
        "SELECT format,width,height,digest,byte_count FROM media_representations
        WHERE source_id={id}::uuid AND profile LIKE 'responsive:%'"
    )
    .select_as::<Encoded>()
    .await?;
    Ok(Some((id, rows)))
}

async fn tick(site: Uuid) -> Result<bool> {
    if !catalog::find(&site.to_string())
        .await?
        .is_some_and(|s| s.enabled)
    {
        return Ok(false);
    }
    let lease = crate::lifecycle::site_operation_lease(site).await?;
    // Check only placement and the private hint until there is work. Idle
    // sites need no tenant connections even after a cold start.
    let location = super::super::placement::location(site).await?;
    if !has_hint(&location.root)? {
        return Ok(false);
    }
    let data = accounts::site_connection(site).await?;
    let pending=data.read(async |conn|{
        let next=db::query!(conn,"SELECT s.id::text AS source,s.optimization_request::text AS request,
            r.format,r.digest,r.byte_count FROM media_sources s JOIN media_representations r ON r.source_id=s.id
            WHERE s.optimization_request IS NOT NULL AND r.profile={REPRESENTATION_PROFILE}
            ORDER BY s.created_at,s.id LIMIT 1").select_one_as::<Pending>().await?;
        let Some(job)=next else {return Ok(None)};
        let profile=current(conn).await?.profile.normalize()?;
        let key=serde_json::to_value(&profile)?;
        let reuse=reusable(conn,&job,&key).await?;
        Ok(Some((job,profile,key,reuse)))
    }).await?;
    let Some((job, profile, settings, reuse)) = pending else {
        return data.transaction(async |_conn,tx| {
            if tx.query("SELECT EXISTS(SELECT 1 FROM media_sources WHERE optimization_request IS NOT NULL)").scalar::<bool>().await? == Some(true) {
                return Ok(true);
            }
            if has_hint(&location.root)? {
                let path=location.root.join(PENDING);
                fs::remove_file(&path)?;
                sync_ancestors(&location.root,&path)?;
            }
            Ok(false)
        }).await;
    };
    let root = location.root.clone();
    let stage = stage_dir(lease, &root).await?;
    let work = crate::execution::acquire(site, "media").await;
    let (job, _stage, result) = work
        .run(move || {
            let result = (|| -> Result<Vec<Candidate>> {
                let key = representation_key(&job.source, &job.format, &job.digest)?;
                let fallback = verified_file(&root, &key)?;
                if let Some((other, rows)) = reuse {
                    let copies = rows
                        .into_iter()
                        .map(|info| {
                            let path = verified_file(&root, &info.key(&other)?)?;
                            if digest_file(&path)? != (info.digest.clone(), info.byte_count) {
                                return Err(Error::msg("Invalid reusable Media object"));
                            }
                            Ok(Candidate { staged: path, info })
                        })
                        .collect::<Result<Vec<_>>>();
                    if copies.is_ok()
                        && digest_file(&fallback)? == (job.digest.clone(), job.byte_count)
                    {
                        return copies;
                    }
                }
                generate(&fallback, &stage, &job, &profile)
            })();
            (job, stage, result)
        })
        .await?;
    let source = &job.source;
    let request = &job.request;
    let root = &location.root;
    if !catalog::find(&site.to_string())
        .await?
        .is_some_and(|s| s.enabled)
    {
        return Ok(false);
    }
    data.transaction(async |conn,tx|{
        if db::query!(tx,"SELECT true FROM media_sources WHERE id={source}::uuid AND optimization_request={request}::uuid FOR UPDATE")
            .scalar::<bool>().await?!=Some(true){return Ok(())}
        if serde_json::to_value(current(conn).await?.profile)?!=settings{return Ok(())}
        // Files are immutable. Admit the entire set before altering the verified
        // inventory. A bad destination belongs to this request only. Incomplete
        // filesystem admissions are reclaimable under the maintenance lease.
        let admitted = result.and_then(|candidates| {
            for Candidate { info, staged } in &candidates {
                let key = info.key(source)?;
                admit(location.reuse.as_ref(), root, staged, &key, &info.digest, info.byte_count)?;
            }
            Ok(candidates)
        });
        let Ok(candidates)=admitted else{
            db::query!(tx,"UPDATE media_sources SET optimization_request=NULL,optimization_failed=true WHERE id={source}::uuid").statement().await?;
            eprintln!("Media optimization failed: site={site} source={source}");
            return Ok(())
        };
        db::query!(tx,"DELETE FROM media_representations WHERE source_id={source}::uuid AND profile LIKE 'responsive:%'").statement().await?;
        for Candidate{info,..} in candidates{
            let Encoded{format,width,height,digest,byte_count}=info;
            let name=format!("responsive:{format}:{width}");
            db::query!(tx,"INSERT INTO media_representations(source_id,profile,format,digest,byte_count,width,height)
                VALUES({source}::uuid,{name},{format},{digest},{byte_count},{width},{height})").statement().await?;
        }
        db::query!(tx,"UPDATE media_sources SET optimization_request=NULL,optimization_failed=false,optimized_for={settings}::jsonb WHERE id={source}::uuid").statement().await?;
        Ok(())
    }).await?;
    Ok(true)
}

pub(crate) struct ImageSet {
    pub fallback: Representation,
    pub variants: Vec<Representation>,
}
pub(crate) async fn publication_images(
    conn: &db::Connection,
    site: Uuid,
    mut references: BTreeSet<MediaRef>,
    fallback_only: impl Iterator<Item = MediaRef>,
) -> Result<BTreeMap<MediaRef, ImageSet>> {
    // The logo and icon only need the clean fallback, unless also used in
    // responsive content. Batch the complete exact set for the metadata read.
    let responsive = !references.is_empty();
    let wanted = serde_json::to_value(&references)?;
    references.extend(fallback_only);
    let mut sets = representations(conn, site, &references)
        .await?
        .into_iter()
        .map(|(reference, fallback)| {
            (
                reference,
                ImageSet {
                    fallback,
                    variants: Vec::new(),
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    if !responsive {
        return Ok(sets);
    }
    #[derive(db::FromRow)]
    struct Row {
        media_id: String,
        source: String,
        format: String,
        digest: String,
        byte_count: i64,
        width: i32,
        height: i32,
    }
    let rows:Vec<Row>=db::query!(conn,r#"SELECT w."mediaId"::text AS media_id,r.source_id::text AS source,r.format,r.digest,r.byte_count,r.width,r.height
        FROM jsonb_to_recordset({wanted}::jsonb) AS w("mediaId" uuid,"sourceRevision" uuid)
        JOIN media_representations r ON r.source_id=w."sourceRevision"
        WHERE r.profile LIKE 'responsive:%' ORDER BY r.source_id,r.format,r.width"#).select_as().await?;
    let root = root(site).await?;
    for Row {
        media_id,
        source,
        format,
        digest,
        byte_count,
        width,
        height,
    } in rows
    {
        let item = Encoded {
            format,
            width,
            height,
            digest,
            byte_count,
        }
        .representation(&root, &source)?;
        let reference = MediaRef {
            media_id,
            source_revision: source,
        };
        sets.get_mut(&reference)
            .ok_or_else(|| Error::msg("Unknown prepared Media source"))?
            .variants
            .push(item);
    }
    Ok(sets)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_reestablishes_the_wake_marker_without_truncating_unknown_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        fs::create_dir(root.join("media"))?;
        let path = root.join(PENDING);
        assert!(!has_hint(&root)?);
        mark(&root)?;
        mark(&root)?;
        assert!(has_hint(&root)?);
        fs::remove_file(&path)?;
        mark(&root)?;
        assert!(has_hint(&root)?);
        fs::write(&path, b"unrelated")?;
        assert!(mark(&root).is_err());
        assert_eq!(fs::read(path)?, b"unrelated");
        Ok(())
    }

    #[test]
    fn profiles_are_explicit_and_canonical() {
        let p = Profile {
            widths: vec![640, 320, 320],
            webp_quality: None,
            avif_quality: Some(100),
        };
        assert_eq!(p.clone().normalize().unwrap().widths, [320, 640]);
        for quality in [0, 101] {
            assert!(
                Profile {
                    webp_quality: Some(quality),
                    ..p.clone()
                }
                .normalize()
                .is_err()
            )
        }
        assert!(
            Profile {
                widths: vec![0],
                ..p
            }
            .normalize()
            .is_err()
        );
        assert!(
            Profile {
                widths: vec![],
                webp_quality: None,
                avif_quality: None
            }
            .normalize()
            .is_ok()
        )
    }
}
