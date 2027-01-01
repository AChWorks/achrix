// SPDX-License-Identifier: MPL-2.0
//! Term revisions are selected independently of the content, settings and
//! Theme queues. The ordinary publication journal owns the pointer switch.
use super::*;

#[derive(schemars::JsonSchema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Publish {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// Copy taxonomy_digest from taxonomy_publish_review.
    taxonomy_digest: String,
    /// Pass the entire conditions object from the same review unchanged.
    conditions: Preconditions,
}

#[derive(schemars::JsonSchema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Lookup {
    /// UUID sent to taxonomy_publish by this connection.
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

#[derive(schemars::JsonSchema, Serialize, Deserialize)]
pub(crate) struct RouteConflict {
    term_id: String,
    path: String,
}

// Help the operator correct conflicting slugs before activation. Final
// route admission still verifies every staged artifact, including pagination.
async fn route_conflicts(
    conn: &db::Connection,
    site: Uuid,
    binding: &Binding,
    settings: &Settings,
    claims: &OriginClaims,
    rows: &[PendingTerm],
) -> Result<Vec<RouteConflict>> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    // Vocabulary activation keeps the exact live post set. Only changed
    // terms, successors and their new ancestors can gain archive pages.
    let graph = Graph::load(conn, true, None).await?;
    let mut roots = BTreeSet::new();
    for row in rows {
        roots.extend(
            graph
                .path(&row.term_id)?
                .into_iter()
                .map(|term| term.id.as_str()),
        );
    }
    let ids = serde_json::to_value(&roots)?;
    #[derive(db::FromRow)]
    struct Size {
        id: String,
        posts: i64,
    }
    let sizes: Vec<Size> = db::query!(
        conn,
        r"WITH RECURSIVE sources(root,id) AS (
        SELECT value::uuid,value::uuid FROM jsonb_array_elements_text({ids}::jsonb)
        UNION
        SELECT s.root,r.term_id FROM sources s JOIN taxonomy_revisions r
          ON (NOT r.retired AND r.parent_id=s.id) OR (r.retired AND r.replacement_id=s.id)
        JOIN taxonomy_terms t ON t.id=r.term_id AND r.id=t.head_revision
    )
    SELECT s.root::text AS id,count(DISTINCT p.content_id) AS posts
    FROM sources s JOIN editorial_revision_terms m ON m.term_id=s.id
    JOIN publication_content p ON p.active_revision=m.revision_id GROUP BY s.root"
    )
    .select_as()
    .await?;
    let sizes = sizes
        .into_iter()
        .map(|row| (row.id, row.posts))
        .collect::<BTreeMap<_, _>>();
    let mut proposed = BTreeMap::<String, Vec<(&str, i32)>>::new();
    for id in roots {
        let path = graph.0[id].path(binding, settings)?;
        let posts = sizes.get(id).copied().unwrap_or_default() as usize;
        for page in 1..=collections::count_pages(posts)?.max(1) {
            proposed
                .entry(page_path(&path, page))
                .or_default()
                .push((id, page));
        }
    }
    let paths = serde_json::to_value(proposed.keys().collect::<Vec<_>>())?;
    let existing: Vec<Route> = db::query!(
        conn,
        "SELECT r.route,r.owner_key,r.status,r.target
        FROM jsonb_array_elements_text({paths}::jsonb) i
        JOIN publication_routes r ON r.route=i.value"
    )
    .select_as()
    .await?;
    let owners = existing
        .into_iter()
        .map(|r| (r.route, r.owner_key))
        .collect::<BTreeMap<_, _>>();
    let mut conflicts = Vec::new();
    for (path, ids) in proposed {
        let duplicate = ids.len() > 1;
        for (id, page) in ids {
            if duplicate
                || owners.get(&path).is_some_and(|v| *v != owner(id, page))
                || verify_route(site, claims, &path).is_err()
            {
                conflicts.push(RouteConflict {
                    term_id: id.to_owned(),
                    path: path.clone(),
                });
            }
        }
    }
    Ok(conflicts)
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
                let settings=settings::value(conn,s.settings_revision.as_deref()).await?;
                let conflicts=route_conflicts(conn,site,&binding,&settings,&claims,&rows).await?;
                let taxonomy_digest=digest(&rows)?;
                let target=Direct::Taxonomy{taxonomy_digest:taxonomy_digest.clone()};
                let conditions=Preconditions{
                    expected_intent:s.intent_version.to_string(),
                    expected_generation:s.active_generation,
                    expected_dependencies:target.bind(&theme.dependency(&claims.identity()?)),
                };
                Ok(serde_json::json!({"conditions":conditions,"changes":rows,"conflicts":conflicts,"taxonomy_digest":taxonomy_digest}))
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

fn archive_base(kind: &str, slug: &str, binding: &Binding, settings: &Settings) -> Result<String> {
    let prefix = if kind == "tag" {
        &settings.tag_prefix
    } else {
        &settings.category_prefix
    };
    let route = if prefix.is_empty() {
        format!("/{slug}")
    } else {
        format!("/{prefix}/{slug}")
    };
    Ok(editorial::canonical_at(binding, &route)?.path().to_owned())
}
impl Term {
    fn path(&self, binding: &Binding, settings: &Settings) -> Result<String> {
        archive_base(&self.kind, &self.slug, binding, settings)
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
    content_id: String,
    revision_id: String,
    term_id: String,
    is_primary: bool,
    selected: bool,
}

#[derive(Default)]
pub(super) struct Projection {
    graph: Graph,
    pub(super) revisions: BTreeMap<String, String>,
    pub(super) affected: Ids,
    stable: bool,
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
            if !refresh && changes.is_empty() {
                let targets = serde_json::to_value(owners)?;
                *changes=db::query!(conn,r#"SELECT p.content_id::text AS content_id,p.kind,
                    p.active_revision::text AS revision_id,NULL::text AS route,
                    to_char(p.first_published_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS published_at,
                    to_char(p.first_published_on,'YYYY-MM-DD') AS published_on,p.archive_page AS previous_page,false AS dirty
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
                SELECT content_id,revision_id,true AS selected FROM selected
                UNION ALL SELECT p.content_id,p.active_revision,false FROM selected s JOIN publication_content p ON p.content_id=s.content_id
                WHERE p.active_revision IS NOT NULL
            )
            SELECT r.content_id::text AS content_id,m.revision_id::text AS revision_id,m.term_id::text AS term_id,m.is_primary,r.selected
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
            let mut before = BTreeSet::new();
            let mut after = BTreeSet::new();
            for member in &memberships {
                let set = if member.selected {
                    &mut after
                } else {
                    &mut before
                };
                for term in result.graph.path(&member.term_id)? {
                    result.affected.insert(term.id.clone());
                    set.insert((&member.content_id, &term.id));
                }
            }
            result.stable = before == after;
        }
        for member in memberships.into_iter().filter(|m| m.selected) {
            // A term projection may also refresh a post's featured widths.
            // Update cards in its other classifications in the same generation.
            if heads && !refresh {
                result.affected.extend(
                    result
                        .graph
                        .path(&member.term_id)?
                        .iter()
                        .map(|term| term.id.clone()),
                );
            }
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

    fn crumbs(
        &self,
        binding: &Binding,
        labels: &render::Labels,
        path: &[&Term],
    ) -> Vec<settings::NavLink> {
        let mut links = vec![settings::NavLink {
            href: absolute(binding, &path_at(binding, "/")),
            label: labels.home.to_owned(),
        }];
        links.extend(path.iter().rev().map(|t| settings::NavLink {
            href: absolute(binding, &self.paths[&t.id]),
            label: t.name.clone(),
        }));
        links
    }

    pub(super) fn card_terms(
        &self,
        binding: &Binding,
        revision: &str,
    ) -> Result<Vec<render::CardTerm>> {
        let mut terms = Vec::<render::CardTerm>::new();
        let mut positions = BTreeMap::new();
        for member in self.selected.get(revision).into_iter().flatten() {
            for (depth, t) in self.graph.path(&member.term_id)?.iter().enumerate() {
                let index = *positions.entry(&t.id).or_insert_with(|| {
                    terms.push(render::CardTerm {
                        id: t.id.clone(),
                        kind: t.kind.clone(),
                        name: t.name.clone(),
                        slug: t.slug.clone(),
                        url: absolute(binding, &self.paths[&t.id]),
                        direct: false,
                        primary: false,
                    });
                    terms.len() - 1
                });
                if depth == 0 {
                    terms[index].direct = true;
                    terms[index].primary |= member.is_primary;
                }
            }
        }
        Ok(terms)
    }

    pub(super) fn decorate(
        &self,
        binding: &Binding,
        revision: &str,
        labels: &render::Labels,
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
                    let crumbs = self.crumbs(binding, labels, &path);
                    body.breadcrumbs = crumbs
                        .iter()
                        .map(|link| (link.label.clone(), link.href.clone()))
                        .collect();
                    body.content
                        .insert_str(0, &render::breadcrumbs(&crumbs, labels));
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
        // Preserve the single-root content fragment contract for split
        // article Themes, including their required-markup verification.
        if !seen.is_empty() {
            body.content = format!(r#"<div class="achrix-classified">{}</div>"#, body.content);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Listing {
    pages: BTreeMap<i32, Vec<Entry>>,
    changed: BTreeSet<i32>,
}
type Listings = BTreeMap<String, Listing>;
type Collections = BTreeMap<(String, String), Collection>;

impl Projection {
    /// Resolve descendants and replacement sources in one set read, excluding
    /// the pre-edit versions. DISTINCT removes direct + inherited duplicates.
    async fn listings(&self, plan: &Plan<'_>, ids: &Value, entries: &[Entry]) -> Result<Listings> {
        let conn = plan.conn;
        let stable = self.stable;
        let page_size = collections::ARCHIVE_PAGE_SIZE as i64;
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
            WHERE {stable} OR p.content_id NOT IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))
        ), numbered AS (
            SELECT m.*,((row_number() OVER (PARTITION BY root ORDER BY first_published_at DESC,content_id DESC)-1)/{page_size}::bigint+1)::integer AS page
            FROM members m WHERE {stable}
        ), selected AS (
            SELECT m.*,0 AS page FROM members m WHERE NOT {stable}
            UNION ALL
            SELECT n.* FROM numbered n WHERE (root,page) IN (
                SELECT root,page FROM numbered WHERE content_id IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))
            )
        )
        SELECT p.page,p.root::text AS root,active.listing
        FROM selected p JOIN publication_content active ON active.content_id=p.content_id"#).select().await?;
        let mut listings = Listings::new();
        let edits = entries
            .iter()
            .map(|item| (item.content_id.as_str(), item))
            .collect::<BTreeMap<_, _>>();
        // Corrections preserve publication order. Fetch only the affected
        // pages and skip rendering when the exposed listing fields match.
        for row in rows {
            let item: Entry = serde_json::from_value(row.try_get("listing")?)?;
            let listing = listings.entry(row.try_get("root")?).or_default();
            let page: i32 = row.try_get("page")?;
            let entry = if let Some(&new) = edits.get(item.content_id.as_str()) {
                if !same_listing(
                    std::slice::from_ref(&item),
                    std::slice::from_ref(new),
                    plan.presentation.custom_markup(),
                ) {
                    listing.changed.insert(page);
                }
                new.clone()
            } else {
                item
            };
            listing.pages.entry(page).or_default().push(entry);
        }
        if !self.stable {
            for item in entries {
                if let Some(members) = self.selected.get(&item.revision_id) {
                    let mut seen = BTreeSet::new();
                    for member in members {
                        for term in self.graph.path(&member.term_id)? {
                            if seen.insert(&term.id) {
                                listings
                                    .entry(term.id.clone())
                                    .or_default()
                                    .pages
                                    .entry(0)
                                    .or_default()
                                    .push(item.clone());
                            }
                        }
                    }
                }
            }
        }
        for listing in listings.values_mut() {
            for items in listing.pages.values_mut() {
                items.sort_unstable_by(|a, b| {
                    b.published_at
                        .cmp(&a.published_at)
                        .then_with(|| b.content_id.cmp(&a.content_id))
                });
            }
        }
        Ok(listings)
    }

    pub(super) fn focus(&mut self, route: &str) {
        self.affected.retain(|id| {
            self.paths.get(id).is_some_and(|path| {
                route == path || route.strip_prefix(path).is_some_and(|s| s.starts_with('/'))
            })
        });
    }
    pub(super) fn images(&self) -> BTreeSet<MediaRef> {
        self.affected
            .iter()
            .filter_map(|id| self.graph.0.get(id))
            .filter(|t| !t.retired)
            .filter_map(Term::image)
            .collect()
    }

    pub(super) async fn archives(
        &self,
        plan: &mut Plan<'_>,
        entries: &[Entry],
        ids: &Value,
        images: &BTreeMap<MediaRef, Picture>,
        collections: &mut Collections,
        updated: &mut Vec<Collection>,
    ) -> Result<()> {
        if self.affected.is_empty() {
            return Ok(());
        }
        let mut listings = self.listings(plan, ids, entries).await?;
        let mut page_counts_changed = false;
        let mut removed_owners = Vec::new();
        for id in &self.affected {
            let key = ("taxonomy".to_owned(), id.clone());
            let previous = collections.get(&key).map_or(0, |c| c.pages);
            let mut count = 0;
            if let Some(path) = self.paths.get(id) {
                let listing = listings.remove(id).unwrap_or_default();
                let whole = listing.pages.get(&0).map_or(&[][..], Vec::as_slice);
                count = if self.stable {
                    previous
                } else {
                    collections::count_pages(whole.len())?.max(1)
                };
                let term = &self.graph.0[id];
                let labels = plan.presentation.labels();
                let crumbs = self.crumbs(&plan.binding, labels, &self.graph.path(id)?[1..]);
                let image = term.image().and_then(|reference| images.get(&reference));
                let changed = if self.stable {
                    listing.changed
                } else {
                    (1..=count).collect()
                };
                for number in changed {
                    let page = if self.stable {
                        listing.pages[&number].as_slice()
                    } else {
                        let start = (number as usize - 1) * collections::ARCHIVE_PAGE_SIZE;
                        &whole[start..whole.len().min(start + collections::ARCHIVE_PAGE_SIZE)]
                    };
                    let route = page_path(path, number);
                    if plan.preview_path.is_some_and(|target| target != route) {
                        continue;
                    }
                    let mut navigation = Vec::new();
                    if number > 1 {
                        navigation.push((
                            absolute(&plan.binding, &page_path(path, number - 1)),
                            labels.previous.into(),
                        ));
                    }
                    if number < count {
                        navigation.push((
                            absolute(&plan.binding, &page_path(path, number + 1)),
                            labels.next.into(),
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
                        image: image.map(|p| p.fallback.url.as_str()),
                        picture: image,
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
                    removed_owners.push(owner(id, number));
                    plan.add(page_path(path, number), owner(id, number), Artifact::Gone)?;
                }
            }
        }
        if !removed_owners.is_empty() {
            let removed = serde_json::to_value(removed_owners)?;
            let previous: Vec<Route> = db::query!(
                plan.conn,
                "SELECT r.route,r.owner_key,r.status,r.target
                FROM jsonb_array_elements_text({removed}::jsonb) i
                JOIN publication_routes r ON r.owner_key=i.value WHERE r.status='redirect'"
            )
            .select_as()
            .await?;
            for route in previous {
                plan.add(route.route, route.owner_key, Artifact::Gone)?;
            }
        }
        if plan.preview_path.is_some() {
            return Ok(());
        }
        if plan.base.is_some() && (self.refresh || self.heads) {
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
                // A merged source page has no meaningful page-number
                // correspondence to a differently ordered target archive.
                Some(target) if target.id != id => {
                    Artifact::Redirect(absolute(&plan.binding, &self.paths[&target.id]))
                }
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
            // On page-count changes the partition also needs unaffected
            // canonical paths. Read only the indexed page-one routes and
            // counts, without loading every term revision or description.
            let mut inventory = BTreeMap::<String, (String, i32)>::new();
            if !self.refresh && !self.heads {
                let retained=plan.conn.query("SELECT c.bucket,c.pages,r.route
                    FROM publication_collections c JOIN taxonomy_terms t ON t.id=CASE WHEN c.kind='taxonomy' THEN c.bucket::uuid END
                    JOIN taxonomy_revisions v ON v.id=t.active_revision
                    JOIN publication_routes r ON r.owner_key='taxonomy:'||c.bucket||':1' AND r.status='active'
                    WHERE c.kind='taxonomy' AND NOT v.noindex AND NOT v.retired").select().await?;
                for row in retained {
                    let id: String = row.try_get("bucket")?;
                    if !self.affected.contains(&id) {
                        inventory.insert(id, (row.try_get("route")?, row.try_get("pages")?));
                    }
                }
            }
            for term in self.graph.0.values().filter(|t| !t.retired && !t.noindex) {
                if let Some(c) = collections.get(&("taxonomy".into(), term.id.clone())) {
                    inventory.insert(term.id.clone(), (self.paths[&term.id].clone(), c.pages));
                }
            }
            for (base, count) in inventory.into_values() {
                for n in 1..=count {
                    routes.push(page_path(&base, n));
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
                    content_id: "article".into(),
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
        projection.decorate(&binding, "post", render::labels("en"), &mut body)?;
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
            picture: Some(&Picture {
                fallback: Candidate {
                    url: "https://example.test/blog/image.png".into(),
                    mime: "image/png".into(),
                    width: 800,
                    height: 600,
                },
                variants: vec![],
            }),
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
        assert!(html.contains(r#"<picture><img src="https://example.test/blog/image.png" alt="" width="800" height="600" loading="eager" fetchpriority="high"></picture>"#));
        assert!(html.contains("&lt;script&gt;test&lt;/script&gt;"));
        assert!(html.contains("&lt;Home&gt;"));
        Ok(())
    }
}
