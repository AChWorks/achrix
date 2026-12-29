// SPDX-License-Identifier: MPL-2.0
//! Term revisions are selected independently of the content, settings and
//! Theme queues. The ordinary publication journal owns the pointer switch.
use super::*;

#[derive(schemars::JsonSchema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Publish {
    operation_id: String,
    taxonomy_digest: String,
    conditions: Preconditions,
}

#[derive(schemars::JsonSchema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Lookup {
    operation_id: String,
}

#[derive(schemars::JsonSchema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Empty {}

#[derive(schemars::JsonSchema, Deserialize, Serialize, db::FromRow)]
pub(crate) struct PendingTerm {
    term_id: String,
    revision_id: String,
    kind: String,
    name: String,
    slug: String,
    parent_id: Option<String>,
    retired: bool,
    replacement_id: Option<String>,
    noindex: bool,
    description: String,
    seo_title: String,
    seo_description: String,
    image_revision: Option<String>,
}

async fn pending(conn: &db::Connection) -> Result<Vec<PendingTerm>> {
    conn.query(
        "SELECT t.id::text AS term_id,r.id::text AS revision_id,t.kind,r.name,r.slug,
        r.parent_id::text AS parent_id,r.retired,r.replacement_id::text AS replacement_id,r.noindex,
        r.description,r.seo_title,r.seo_description,r.image_revision::text AS image_revision
        FROM taxonomy_terms t JOIN taxonomy_revisions r ON r.id=t.head_revision
        WHERE t.active_revision IS DISTINCT FROM t.head_revision ORDER BY t.id",
    )
    .select_as()
    .await
}

fn digest(rows: &[PendingTerm]) -> Result<String> {
    Ok(crate::digest::bytes(&serde_json::to_vec(rows)?))
}

pub(super) async fn current(conn: &db::Connection, expected: &str) -> Result<bool> {
    let rows = pending(conn).await?;
    Ok(!rows.is_empty() && digest(&rows)? == expected)
}

fn parse<T: serde::de::DeserializeOwned>(input: Value) -> Result<T> {
    serde_json::from_value(input).map_err(|_| editorial::invalid("invalid_taxonomy_publication"))
}

pub async fn taxonomy(actor: &Principal, site: Uuid, op: &str, input: Value) -> Result<Value> {
    let capability = SiteCapability::TaxonomyPublish;
    match op {
        "taxonomy_publish_review" => {
            let _: Empty = parse(input)?;
            accounts::read_site(actor,site,capability,async |conn| {
                let s=state(conn).await?;
                let binding=settings::binding(site).await?;
                let claims=OriginClaims::load(laravel::config().section::<Topology>(),binding.origin()).await?;
                let theme=ThemeChoice::for_revision(conn,site,s.theme_revision).await?;
                let rows=pending(conn).await?;
                let taxonomy_digest=digest(&rows)?;
                let target=Direct::Taxonomy{taxonomy_digest:taxonomy_digest.clone()};
                let conditions=Preconditions{
                    expected_intent:s.intent_version.to_string(),
                    expected_generation:s.active_generation,
                    expected_dependencies:target.bind(&theme.dependency(&claims.identity()?)),
                };
                Ok(serde_json::json!({"conditions":conditions,"changes":rows,"taxonomy_digest":taxonomy_digest}))
            }).await
        }
        "taxonomy_publish" => {
            let Publish {
                operation_id,
                taxonomy_digest,
                conditions,
            } = parse(input)?;
            let result = apply(
                actor,
                site,
                Apply {
                    operation_id,
                    direct: Some(Direct::Taxonomy { taxonomy_digest }),
                    expected_intent: conditions.expected_intent,
                    expected_generation: conditions.expected_generation,
                    expected_dependencies: Some(conditions.expected_dependencies),
                },
            )
            .await?;
            Ok(serde_json::to_value(result)?)
        }
        "taxonomy_publish_receipt" => {
            let Lookup { operation_id } = parse(input)?;
            let result = receipt(actor, site, &operation_id, capability).await?;
            Ok(serde_json::json!({"receipt":result}))
        }
        _ => Err(laravel::abort(404)),
    }
}

/// Persist the exact selected revisions even if work resumes after the
/// pointer moved and a writer advanced a term head in the meantime.
pub(super) async fn finish(
    tx: &mut db::Transaction<'_>,
    revisions: &BTreeMap<String, String>,
) -> Result<()> {
    if !revisions.is_empty() {
        let selected = serde_json::to_value(revisions)?;
        db::query!(
            tx,
            "UPDATE taxonomy_terms t SET active_revision=selected.value::uuid
            FROM jsonb_each_text({selected}::jsonb) selected WHERE t.id=selected.key::uuid"
        )
        .statement()
        .await?;
    }
    Ok(())
}

#[derive(db::FromRow, Debug)]
struct Term {
    id: String,
    revision_id: String,
    kind: String,
    name: String,
    parent_id: Option<String>,
    slug: String,
    description: String,
    seo_title: String,
    seo_description: String,
    image_id: Option<String>,
    image_revision: Option<String>,
    retired: bool,
    replacement_id: Option<String>,
    noindex: bool,
}

impl Term {
    fn path(&self, binding: &Binding, settings: &Settings) -> Result<String> {
        let prefix = if self.kind == "tag" {
            &settings.tag_prefix
        } else {
            &settings.category_prefix
        };
        let route = if prefix.is_empty() {
            format!("/{}", self.slug)
        } else {
            format!("/{prefix}/{}", self.slug)
        };
        Ok(editorial::canonical_at(binding, &route)?.path().to_owned())
    }
    fn image(&self) -> Option<MediaRef> {
        Some(MediaRef {
            media_id: self.image_id.clone()?,
            source_revision: self.image_revision.clone()?,
        })
    }
}

type Ids = BTreeSet<String>;
#[derive(Default)]
struct Graph(BTreeMap<String, Term>);

impl Graph {
    /// A local post edit needs only its old and new terms and the paths
    /// above them. Full inventories are for taxonomy-wide work and transfer.
    async fn load(conn: &db::Connection, heads: bool, roots: Option<&Ids>) -> Result<Self> {
        if roots.is_some_and(BTreeSet::is_empty) {
            return Ok(Self::default());
        }
        let all = roots.is_none();
        let wanted = serde_json::to_value(roots.cloned().unwrap_or_default())?;
        let rows:Vec<Term>=db::query!(conn,"WITH RECURSIVE wanted(id) AS (
             (SELECT id FROM taxonomy_terms WHERE {all}
               UNION ALL SELECT value::uuid FROM jsonb_array_elements_text({wanted}::jsonb))
             UNION
             SELECT COALESCE(r.replacement_id,r.parent_id)
             FROM wanted w JOIN taxonomy_terms t ON t.id=w.id
             JOIN taxonomy_revisions r ON r.id=CASE WHEN {heads} THEN t.head_revision ELSE t.active_revision END
             WHERE NOT {all} AND COALESCE(r.replacement_id,r.parent_id) IS NOT NULL
         )
         SELECT t.id::text AS id,r.id::text AS revision_id,t.kind,r.name,r.parent_id::text AS parent_id,
           r.slug,r.description,r.seo_title,r.seo_description,r.image_id::text AS image_id,
           r.image_revision::text AS image_revision,r.retired,r.replacement_id::text AS replacement_id,r.noindex
         FROM wanted w JOIN taxonomy_terms t ON t.id=w.id
         JOIN taxonomy_revisions r ON r.id=CASE WHEN {heads} THEN t.head_revision ELSE t.active_revision END")
         .select_as().await?;
        Ok(Self(rows.into_iter().map(|t| (t.id.clone(), t)).collect()))
    }

    /// Retired terms with an explicit replacement follow it even for old
    /// immutable post revisions. Unreplaced retirements have no public link.
    fn path(&self, id: &str) -> Result<Vec<&Term>> {
        let mut path = Vec::new();
        let mut cursor = Some(id);
        let mut seen = BTreeSet::new();
        while let Some(next) = cursor {
            if !seen.insert(next) {
                return Err(conflict("taxonomy_cycle"));
            }
            let term = self
                .0
                .get(next)
                .ok_or_else(|| conflict("taxonomy_not_published"))?;
            if term.retired {
                cursor = term.replacement_id.as_deref();
            } else {
                path.push(term);
                cursor = term.parent_id.as_deref();
            }
        }
        Ok(path)
    }

    fn descendants(&self, changed: &Ids) -> Ids {
        let mut children = BTreeMap::<&str, Vec<&str>>::new();
        for row in self.0.values() {
            if let Some(parent) = if row.retired {
                &row.replacement_id
            } else {
                &row.parent_id
            } {
                children.entry(parent).or_default().push(&row.id);
            }
        }
        let mut frontier = changed.iter().map(String::as_str).collect::<Vec<_>>();
        let mut affected = Ids::new();
        while let Some(next) = frontier.pop() {
            if affected.insert(next.to_owned())
                && let Some(more) = children.get(next)
            {
                frontier.extend(more);
            }
        }
        affected
    }
}

#[derive(db::FromRow)]
struct Member {
    revision_id: String,
    term_id: String,
    is_primary: bool,
    selected: bool,
}

#[derive(Default)]
pub(super) struct Projection {
    graph: Graph,
    pub(super) revisions: BTreeMap<String, String>,
    affected: Ids,
    selected: BTreeMap<String, Vec<Member>>,
    pub(super) removed_images: BTreeSet<MediaRef>,
    paths: BTreeMap<String, String>,
    heads: bool,
    refresh: bool,
}

impl Projection {
    pub(super) async fn prepare(
        plan: &Plan<'_>,
        settings: &Settings,
        heads: bool,
        changes: &mut Vec<Change>,
    ) -> Result<Self> {
        let conn = plan.conn;
        let refresh = plan.refresh_archives || plan.base.is_none();
        let mut result = Self {
            heads,
            refresh,
            ..Default::default()
        };
        if heads {
            let previous = Graph::load(conn, false, None).await?;
            result.graph = Graph::load(conn, true, None).await?;
            for term in result.graph.0.values() {
                if previous
                    .0
                    .get(&term.id)
                    .is_none_or(|old| old.revision_id != term.revision_id)
                {
                    result
                        .revisions
                        .insert(term.id.clone(), term.revision_id.clone());
                }
            }
            let changed = result.revisions.keys().cloned().collect();
            let mut owners = previous.descendants(&changed);
            owners.extend(result.graph.descendants(&changed));
            result.affected = owners.clone();
            for id in &changed {
                if previous.0.contains_key(id) {
                    result
                        .affected
                        .extend(previous.path(id)?.iter().map(|t| t.id.clone()));
                }
                result
                    .affected
                    .extend(result.graph.path(id)?.iter().map(|t| t.id.clone()));
            }
            for term in previous.0.values() {
                if let Some(image) = term.image() {
                    result.removed_images.insert(image);
                }
            }
            for term in result.graph.0.values().filter(|t| !t.retired) {
                if let Some(image) = term.image() {
                    result.removed_images.remove(&image);
                }
            }
            // Re-render dependent live posts only. Their queued revisions,
            // first publication dates and content receipts stay untouched.
            if !refresh {
                let targets = serde_json::to_value(owners)?;
                *changes=db::query!(conn,r#"SELECT p.content_id::text AS content_id,p.kind,
                    p.active_revision::text AS revision_id,NULL::text AS route,
                    to_char(p.first_published_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS published_at,
                    p.archive_month,p.archive_page AS previous_page,false AS dirty
                    FROM publication_content p WHERE p.active_revision IN (
                        SELECT m.revision_id FROM jsonb_array_elements_text({targets}::jsonb) i
                        JOIN editorial_revision_terms m ON m.term_id=i.value::uuid)
                    ORDER BY p.content_id"#).select_as().await?;
            }
        }
        let requested = serde_json::to_value(
            changes
                .iter()
                .map(|c| (&c.content_id, &c.revision_id))
                .collect::<BTreeMap<_, _>>(),
        )?;
        let memberships:Vec<Member>=db::query!(conn,"WITH selected AS (
                SELECT key::uuid AS content_id,value::uuid AS revision_id FROM jsonb_each_text({requested}::jsonb)
            ), revisions AS (
                SELECT revision_id,true AS selected FROM selected
                UNION ALL SELECT p.active_revision,false FROM selected s JOIN publication_content p ON p.content_id=s.content_id
                WHERE p.active_revision IS DISTINCT FROM s.revision_id
            )
            SELECT m.revision_id::text AS revision_id,m.term_id::text AS term_id,m.is_primary,r.selected
            FROM revisions r JOIN editorial_revision_terms m ON m.revision_id=r.revision_id
            ORDER BY m.revision_id,m.is_primary DESC,m.term_id").select_as().await?;
        let roots = memberships
            .iter()
            .map(|m| m.term_id.clone())
            .collect::<Ids>();
        if !heads {
            result.graph = Graph::load(conn, false, (!refresh).then_some(&roots)).await?
        }
        if refresh {
            result.affected.extend(result.graph.0.keys().cloned());
        } else if !heads {
            for id in &roots {
                result
                    .affected
                    .extend(result.graph.path(id)?.iter().map(|t| t.id.clone()));
            }
        }
        for member in memberships.into_iter().filter(|m| m.selected) {
            result
                .selected
                .entry(member.revision_id.clone())
                .or_default()
                .push(member);
        }
        for term in result.graph.0.values().filter(|t| !t.retired) {
            result
                .paths
                .insert(term.id.clone(), term.path(&plan.binding, settings)?);
        }
        Ok(result)
    }

    fn crumbs(&self, binding: &Binding, path: &[&Term]) -> Vec<settings::NavLink> {
        let mut links = vec![settings::NavLink {
            href: absolute(binding, &path_at(binding, "/")),
            label: "Home".to_owned(),
        }];
        links.extend(path.iter().rev().map(|t| settings::NavLink {
            href: absolute(binding, &self.paths[&t.id]),
            label: t.name.clone(),
        }));
        links
    }

    pub(super) fn decorate(
        &self,
        binding: &Binding,
        revision: &str,
        body: &mut crate::editorial::document::Rendered,
    ) -> Result<()> {
        let Some(members) = self.selected.get(revision) else {
            return Ok(());
        };
        let mut seen = Ids::new();
        let mut links = String::new();
        for member in members {
            let path = self.graph.path(&member.term_id)?;
            if let Some(term) = path.first()
                && seen.insert(term.id.clone())
            {
                if member.is_primary {
                    body.content
                        .insert_str(0, &render::breadcrumbs(&self.crumbs(binding, &path)));
                } else {
                    links.push_str(&format!(
                        r#"<li><a class="achrix-{}" href="{}">{}</a></li>"#,
                        escape(&term.kind),
                        escape(&absolute(binding, &self.paths[&term.id])),
                        escape(&term.name)
                    ));
                }
            }
        }
        if !links.is_empty() {
            body.content
                .push_str(&format!(r#"<ul class="achrix-terms">{links}</ul>"#));
        }
        Ok(())
    }
}

type Listings = BTreeMap<String, BTreeMap<String, Entry>>;
type Collections = BTreeMap<(String, String), Collection>;

impl Projection {
    /// Resolve descendants and replacement sources in one set read, excluding
    /// the pre-edit versions. DISTINCT removes direct + inherited duplicates.
    async fn listings(
        &self,
        conn: &db::Connection,
        ids: &Value,
        entries: &[Entry],
    ) -> Result<Listings> {
        let roots = serde_json::to_value(
            self.affected
                .iter()
                .filter(|id| self.paths.contains_key(*id))
                .collect::<Vec<_>>(),
        )?;
        let heads = self.heads;
        let rows=db::query!(conn,r#"WITH RECURSIVE sources(root,id) AS (
            SELECT value::uuid,value::uuid FROM jsonb_array_elements_text({roots}::jsonb)
            UNION
            SELECT s.root,r.term_id FROM sources s JOIN taxonomy_revisions r
              ON (NOT r.retired AND r.parent_id=s.id) OR (r.retired AND r.replacement_id=s.id)
            JOIN taxonomy_terms t ON t.id=r.term_id AND r.id=CASE WHEN {heads} THEN t.head_revision ELSE t.active_revision END
        ), members AS (
            SELECT DISTINCT s.root,p.content_id,p.active_revision,p.active_route,p.kind,p.first_published_at
            FROM sources s JOIN editorial_revision_terms m ON m.term_id=s.id
            JOIN publication_content p ON p.active_revision=m.revision_id
            WHERE p.content_id NOT IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))
        )
        SELECT p.root::text AS root,p.content_id::text AS content_id,p.active_revision::text AS revision_id,
            r.title,r.description,p.active_route AS route,p.kind,
            to_char(p.first_published_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS published_at,
            to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS modified_at
        FROM members p JOIN editorial_revisions r ON r.id=p.active_revision"#).select().await?;
        let mut listings = Listings::new();
        for row in rows {
            let item = Entry {
                content_id: row.try_get("content_id")?,
                revision_id: row.try_get("revision_id")?,
                title: row.try_get("title")?,
                description: row.try_get("description")?,
                route: row.try_get("route")?,
                kind: row.try_get("kind")?,
                published_at: row.try_get("published_at")?,
                modified_at: row.try_get("modified_at")?,
            };
            listings
                .entry(row.try_get("root")?)
                .or_default()
                .insert(item.content_id.clone(), item);
        }
        for item in entries {
            if let Some(members) = self.selected.get(&item.revision_id) {
                for member in members {
                    for term in self.graph.path(&member.term_id)? {
                        listings
                            .entry(term.id.clone())
                            .or_default()
                            .insert(item.content_id.clone(), item.clone());
                    }
                }
            }
        }
        Ok(listings)
    }

    pub(super) async fn images(
        &self,
        plan: &mut Plan<'_>,
        prior: &mut BTreeSet<MediaRef>,
    ) -> Result<BTreeMap<MediaRef, String>> {
        let references = self
            .affected
            .iter()
            .filter_map(|id| self.graph.0.get(id))
            .filter(|t| !t.retired)
            .filter_map(Term::image)
            .collect::<BTreeSet<_>>();
        let mut urls = BTreeMap::new();
        if !references.is_empty() {
            let mut representations =
                media::representations(plan.conn, plan.site, &references).await?;
            for reference in references {
                let repr = representations
                    .remove(&reference)
                    .ok_or_else(|| conflict("taxonomy_image_missing"))?;
                let path =
                    representation_route(&plan.binding, &reference, &repr.digest, repr.format);
                prior.remove(&reference);
                urls.insert(reference.clone(), absolute(&plan.binding, &path));
                plan.add(
                    path,
                    format!("media:{}", reference.source_revision),
                    Artifact::Image {
                        path: repr.path,
                        format: repr.format,
                        digest: repr.digest,
                        bytes: repr.byte_count,
                    },
                )?;
            }
        }
        Ok(urls)
    }

    pub(super) async fn archives(
        &self,
        plan: &mut Plan<'_>,
        entries: &[Entry],
        ids: &Value,
        images: &BTreeMap<MediaRef, String>,
        collections: &mut Collections,
        updated: &mut Vec<Collection>,
    ) -> Result<()> {
        if self.affected.is_empty() {
            return Ok(());
        }
        let mut listings = self.listings(plan.conn, ids, entries).await?;
        let mut page_counts_changed = false;
        for id in &self.affected {
            let key = ("taxonomy".to_owned(), id.clone());
            let previous = collections.get(&key).map_or(0, |c| c.pages);
            let mut count = 0;
            if let Some(path) = self.paths.get(id) {
                let mut listing = listings
                    .remove(id)
                    .unwrap_or_default()
                    .into_values()
                    .collect::<Vec<_>>();
                listing.sort_unstable_by(|a, b| {
                    b.published_at
                        .cmp(&a.published_at)
                        .then_with(|| b.content_id.cmp(&a.content_id))
                });
                count = collections::count_pages(listing.len())?.max(1);
                let term = &self.graph.0[id];
                let crumbs = self.crumbs(&plan.binding, &self.graph.path(id)?[1..]);
                let image = term
                    .image()
                    .and_then(|reference| images.get(&reference))
                    .map(String::as_str);
                for number in 1..=count {
                    let start = (number as usize - 1) * collections::ARCHIVE_PAGE_SIZE;
                    let page =
                        &listing[start..listing.len().min(start + collections::ARCHIVE_PAGE_SIZE)];
                    let route = page_path(path, number);
                    let mut navigation = Vec::new();
                    if number > 1 {
                        navigation.push((
                            absolute(&plan.binding, &page_path(path, number - 1)),
                            "Previous page".into(),
                        ));
                    }
                    if number < count {
                        navigation.push((
                            absolute(&plan.binding, &page_path(path, number + 1)),
                            "Next page".into(),
                        ));
                    }
                    let mut title = if term.seo_title.is_empty() {
                        term.name.clone()
                    } else {
                        term.seo_title.clone()
                    };
                    if number > 1 {
                        title.push_str(&format!(" - {number}"))
                    }
                    let info = render::TaxonomyArchive {
                        id,
                        kind: &term.kind,
                        name: &term.name,
                        description: &term.description,
                        seo_title: &term.seo_title,
                        seo_description: &term.seo_description,
                        noindex: term.noindex,
                        image,
                        breadcrumbs: crumbs.clone(),
                        number,
                    };
                    let html = render::collection_page(
                        &title,
                        &absolute(&plan.binding, &route),
                        page,
                        &navigation,
                        &plan.presentation,
                        false,
                        Some(&info),
                    )?;
                    plan.work.collections += 1;
                    plan.add(route, owner(id, number), Artifact::Html(html))?;
                }
            }
            if previous != count {
                page_counts_changed = true;
                let collection = Collection {
                    kind: key.0.clone(),
                    bucket: id.clone(),
                    pages: count,
                };
                if count == 0 {
                    collections.remove(&key);
                } else {
                    collections.insert(key, collection.clone());
                }
                updated.push(collection);
            }
            if !self.refresh
                && !self.heads
                && previous > count
                && let Some(path) = self.paths.get(id)
            {
                for number in count + 1..=previous {
                    plan.add(page_path(path, number), owner(id, number), Artifact::Gone)?;
                }
            }
        }
        if plan.base.is_some() && (self.refresh || self.heads || page_counts_changed) {
            self.history(plan, collections).await?;
        }
        if self.refresh || self.heads || page_counts_changed {
            self.sitemap(plan, collections, updated).await?;
        }
        Ok(())
    }

    async fn history(&self, plan: &mut Plan<'_>, collections: &Collections) -> Result<()> {
        let rows:Vec<Route>=plan.conn.query("SELECT route,owner_key,status,target FROM publication_routes WHERE owner_key LIKE 'taxonomy:%' AND status<>'gone'").select_as().await?;
        for route in rows {
            if plan.routes.contains_key(&route.route) {
                if plan.routes[&route.route].owner_key != route.owner_key {
                    return Err(conflict("publication_route_already_owned"));
                }
                continue;
            }
            let mut parts = route.owner_key.split(':').skip(1);
            let id = parts
                .next()
                .ok_or_else(|| Error::msg("Missing term route identity"))?;
            if !self.affected.contains(id) {
                continue;
            }
            let page: i32 = parts
                .next()
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| Error::msg("Missing term route number"))?;
            let artifact = match self.graph.path(id)?.first() {
                Some(target)
                    if collections
                        .get(&("taxonomy".into(), target.id.clone()))
                        .is_some_and(|c| page <= c.pages) =>
                {
                    Artifact::Redirect(absolute(
                        &plan.binding,
                        &page_path(&self.paths[&target.id], page),
                    ))
                }
                Some(target) if target.id != id => {
                    Artifact::Redirect(absolute(&plan.binding, &self.paths[&target.id]))
                }
                _ => Artifact::Gone,
            };
            plan.add(route.route, route.owner_key, artifact)?;
        }
        Ok(())
    }

    async fn sitemap(
        &self,
        plan: &mut Plan<'_>,
        collections: &mut Collections,
        updated: &mut Vec<Collection>,
    ) -> Result<()> {
        let mut routes = Vec::new();
        if !plan.presentation.settings().discovery.noindex {
            // Page-count changes can touch a previously unknown archive.
            // One metadata-only scan replaces per-term lookups.
            let inventory;
            let graph = if self.refresh || self.heads {
                &self.graph
            } else {
                inventory = Graph::load(plan.conn, false, None).await?;
                &inventory
            };
            for term in graph.0.values().filter(|t| !t.retired && !t.noindex) {
                if let Some(c) = collections.get(&("taxonomy".into(), term.id.clone())) {
                    let base = term.path(&plan.binding, plan.presentation.settings())?;
                    for n in 1..=c.pages {
                        routes.push(page_path(&base, n));
                    }
                }
            }
        }
        let xml = sitemap_pages(&plan.binding, routes.iter().map(|p| (p.as_str(), None)))?;
        update_sitemap_partition(plan, collections, updated, "taxonomy", xml)
    }
}

fn page_path(base: &str, n: i32) -> String {
    if n == 1 {
        base.to_owned()
    } else {
        format!("{base}/page/{n}")
    }
}
fn owner(id: &str, n: i32) -> String {
    format!("taxonomy:{id}:{n}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editorial::document::Rendered;

    fn term(id: &str, parent: Option<&str>) -> Term {
        Term {
            id: id.into(),
            revision_id: format!("r-{id}"),
            kind: "category".into(),
            name: format!("Name <{id}>"),
            parent_id: parent.map(str::to_owned),
            slug: id.into(),
            description: String::new(),
            seo_title: String::new(),
            seo_description: String::new(),
            image_id: None,
            image_revision: None,
            retired: false,
            replacement_id: None,
            noindex: false,
        }
    }

    #[test]
    fn published_paths_follow_replacements_and_ancestors_without_rewriting_history() -> Result<()> {
        let binding = Binding::parse("https://example.test/blog")?;
        let mut projection = Projection::default();
        for row in [
            term("root", None),
            term("child", Some("root")),
            Term {
                retired: true,
                replacement_id: Some("child".into()),
                ..term("merged", None)
            },
            Term {
                retired: true,
                ..term("removed", None)
            },
            Term {
                kind: "tag".into(),
                ..term("topic", None)
            },
        ] {
            projection
                .paths
                .insert(row.id.clone(), row.path(&binding, &Settings::default())?);
            projection.graph.0.insert(row.id.clone(), row);
        }
        let graph = &projection.graph;
        assert_eq!(
            graph
                .path("merged")?
                .into_iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            ["child", "root"]
        );
        assert!(graph.path("removed")?.is_empty());
        assert!(graph.path("draft-only").is_err());
        assert_eq!(
            graph.descendants(&Ids::from(["root".into()])),
            Ids::from(["root".into(), "child".into(), "merged".into()])
        );
        projection.selected.insert(
            "post".into(),
            ["merged", "child", "topic", "removed"]
                .into_iter()
                .map(|id| Member {
                    revision_id: "post".into(),
                    term_id: id.into(),
                    is_primary: id == "merged",
                    selected: true,
                })
                .collect(),
        );
        let mut body = Rendered {
            content: "<p>Text</p>".into(),
            ..Default::default()
        };
        projection.decorate(&binding, "post", &mut body)?;
        assert!(
            body.content
                .contains("https://example.test/blog/category/root")
        );
        assert!(body.content.contains("https://example.test/blog/tag/topic"));
        assert_eq!(body.content.matches("Name &lt;child&gt;").count(), 1);
        assert!(body.content.contains("<p>Text</p>"));
        assert!(!body.content.contains("merged") && !body.content.contains("removed"));
        projection.graph.0.get_mut("root").unwrap().parent_id = Some("child".into());
        assert!(projection.graph.path("child").is_err());
        Ok(())
    }

    #[test]
    fn public_path_uses_binding_and_manual_slug_independent_of_ancestry() -> Result<()> {
        let binding = Binding::parse("https://example.test/news")?;
        let settings = Settings {
            category_prefix: "subjects/tech".into(),
            ..Default::default()
        };
        let mut row = term("example", Some("root"));
        row.slug = "آموزش/tools".into();
        let base = row.path(&binding, &settings)?;
        assert!(base.starts_with("/news/subjects/tech/%"));
        assert!(base.ends_with("/tools"));
        row.parent_id = None;
        assert_eq!(row.path(&binding, &settings)?, base);
        assert_eq!(page_path(&base, 1), base);
        assert_eq!(page_path(&base, 2), format!("{base}/page/2"));
        row.slug = "../outside".into();
        assert!(row.path(&binding, &settings).is_err());
        Ok(())
    }

    #[test]
    fn archive_renders_escaped_public_metadata_and_separate_discovery_policy() -> Result<()> {
        let binding = Binding::parse("https://example.test/blog")?;
        let mut theme = Theme::builtin();
        theme.sources.body=r#"<main data-list="{{ page.kind }}" data-number="{{ page.taxonomy.number }}">{{ body }}</main>"#.into();
        let settings = Settings::default();
        let presentation = render::Presentation::new(&binding, &settings, Some(theme))?;
        let info = render::TaxonomyArchive {
            id: "one",
            kind: "tag",
            name: "A & B",
            description: "<script>test</script>",
            seo_title: "Topic",
            seo_description: "An & example",
            noindex: true,
            image: Some("https://example.test/blog/image.png"),
            breadcrumbs: vec![settings::NavLink {
                label: "<Home>".into(),
                href: "https://example.test/blog/".into(),
            }],
            number: 1,
        };
        let canonical = "https://example.test/blog/tag/example";
        let html = String::from_utf8(render::collection_page(
            "Topic",
            canonical,
            &[],
            &[],
            &presentation,
            false,
            Some(&info),
        )?)
        .unwrap();
        assert!(html.contains(r#"<meta name="robots" content="noindex">"#));
        assert!(html.contains(r#"<meta name="description" content="An &amp; example">"#));
        assert!(
            html.contains(r#"<link rel="canonical" href="https://example.test/blog/tag/example">"#)
        );
        assert!(html.contains(r#"<main data-list="tag" data-number="1">"#));
        assert!(html.contains("<h1>A &amp; B</h1>"));
        assert!(html.contains(r#"<img alt="" src="https://example.test/blog/image.png">"#));
        assert!(html.contains("&lt;script&gt;test&lt;/script&gt;"));
        assert!(html.contains("&lt;Home&gt;"));
        Ok(())
    }
}
