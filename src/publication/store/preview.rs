// SPDX-License-Identifier: MPL-2.0
//! Read-only collection projections for an isolated Theme ticket. The source
//! is publication intent, never arbitrary draft heads. No staging or activation.
use super::*;

pub(crate) async fn stamp(conn: &db::Connection, binding: &Binding) -> Result<String> {
    let s = state(conn).await?;
    Ok(crate::digest::bytes(&serde_json::to_vec(&(
        binding.address(),
        s.intent_version,
        s.active_generation,
    ))?))
}

pub(crate) async fn check(conn: &db::Connection, binding: &Binding, expected: &str) -> Result<()> {
    if stamp(conn, binding).await? != expected {
        return Err(laravel::abort(410));
    }
    Ok(())
}

// Only prepared representations of selected covers and published taxonomy
// banners are reachable. An image URL is not authority to read the library.
pub(crate) async fn image(
    conn: &db::Connection,
    site: Uuid,
    binding: &Binding,
    tail: &str,
) -> Result<(PathBuf, &'static str)> {
    let missing = || laravel::abort(404);
    let (source, file) = tail.split_once('/').ok_or_else(missing)?;
    let source = parse_id(source).map_err(|_| missing())?.to_string();
    #[derive(db::FromRow)]
    struct Cover {
        media_id: String,
        featured: Option<String>,
    }
    // Source UUIDs in immutable documents may use any spelling accepted by
    // the editor. Compare the parsed identity, not the submitted text.
    let covers: Vec<Cover> = db::query!(
        conn,
        r#"SELECT DISTINCT m.media_id::text AS media_id,
        r.document->'attrs'->'featuredImage'->>'sourceRevision' AS featured
        FROM editorial_revision_media m
        JOIN publication_content p ON p.intended_revision=m.revision_id
        JOIN editorial_revisions r ON r.id=m.revision_id
        WHERE m.source_id={source}::uuid
        UNION SELECT r.image_id::text AS media_id, r.image_revision::text AS featured
        FROM taxonomy_terms t JOIN taxonomy_revisions r ON t.active_revision=r.id
        WHERE NOT r.retired AND r.image_revision={source}::uuid"#
    )
    .select_as()
    .await?;
    let media_id = covers
        .into_iter()
        .find(|r| {
            r.featured
                .as_deref()
                .and_then(|v| parse_id(v).ok())
                .is_some_and(|id| id.to_string() == source)
        })
        .ok_or_else(missing)?
        .media_id;
    let reference = MediaRef {
        media_id,
        source_revision: source,
    };
    let mut images = media::publication_images(
        conn,
        site,
        BTreeSet::from([reference.clone()]),
        std::iter::empty(),
    )
    .await?;
    let set = images.remove(&reference).ok_or_else(missing)?;
    if let Some(v) = std::iter::once(set.fallback)
        .chain(set.variants)
        .find(|v| format!("{}.{}", v.digest, v.format) == file)
    {
        return Ok((v.path, v.mime));
    }
    // A retained published card can outlive a responsive profile change.
    // Only serve its exact typed artifact from the confirmed public root.
    let (digest, format) = file.split_once('.').ok_or_else(missing)?;
    if !theme_model::valid_digest(digest) {
        return Err(missing());
    }
    let mime = match format {
        "avif" => "image/avif",
        "webp" => "image/webp",
        "jpeg" => "image/jpeg",
        "png" => "image/png",
        _ => return Err(missing()),
    };
    let route = representation_route(binding, &reference, digest, format);
    let tree = Tree::open(root(site)?.ok_or_else(missing)?)?;
    let active = optional_id(state(conn).await?.root_id)?.ok_or_else(missing)?;
    if tree.active()? != Some(active) {
        return Err(laravel::abort(410));
    }
    let path = tree
        .artifact_path(active, &route, format)
        .map_err(|_| missing())?;
    Ok((path, mime))
}

pub(crate) async fn collection(
    conn: &db::Connection,
    site: Uuid,
    binding: &Binding,
    settings: &Settings,
    presentation: render::Presentation,
    local: &str,
) -> Result<Vec<u8>> {
    let route = path_at(binding, local);
    let claims =
        OriginClaims::load(laravel::config().section::<Topology>(), binding.origin()).await?;
    let tree =
        Tree::open(root(site)?.ok_or_else(|| editorial::invalid("publication_not_configured"))?)?;
    let mut plan = Plan {
        conn,
        site,
        binding: binding.clone(),
        presentation,
        refresh_archives: true,
        refresh_home: true,
        claims,
        base: None,
        tree: &tree,
        preview_path: Some(&route),
        artifacts: BTreeMap::new(),
        routes: BTreeMap::new(),
        work: ProjectionWork::default(),
    };
    let zone = catalog::publication_zone(&db::connection("control")?, &site.to_string()).await?;
    let mut changes = projection_changes(conn, None, false, &zone).await?;
    let mut terms = terms::Projection::prepare(&plan, settings, false, &mut changes).await?;
    terms.focus(&route);
    let ids = serde_json::to_value(changes.iter().map(|c| &c.content_id).collect::<Vec<_>>())?;
    let selected = serde_json::to_value(
        changes
            .iter()
            .filter_map(|c| {
                c.revision_id
                    .as_ref()
                    .map(|id| serde_json::json!({"content_id":c.content_id,"revision_id":id}))
            })
            .collect::<Vec<_>>(),
    )?;
    // Only pending documents need parsing. Retained cards already carry
    // the immutable presentation data chosen by their public generation.
    let mut references = terms.images();
    let mut documents = Vec::new();
    let mut rows = changes.iter_mut().filter(|c| c.revision_id.is_some());
    for revision in editorial::revision_query(conn, &selected)
        .select_as::<Revision>()
        .await?
    {
        let change = rows
            .next()
            .filter(|v| {
                v.content_id == revision.content_id
                    && v.revision_id.as_deref() == Some(revision.revision_id.as_str())
            })
            .ok_or_else(|| conflict("publication_review_changed"))?;
        change.route = Some(
            editorial::canonical_at(binding, &revision.route)?
                .path()
                .into(),
        );
        let doc = Document::parse(revision.schema_version, &revision.document)
            .map_err(|e| editorial::invalid(&e.to_string()))?;
        references.extend(doc.references().iter().cloned());
        documents.push((revision, change, doc));
    }
    if rows.next().is_some() {
        return Err(conflict("publication_review_changed"));
    }
    let mut images = BTreeMap::new();
    for (reference, set) in
        media::publication_images(conn, site, references, std::iter::empty()).await?
    {
        images.insert(reference.clone(), plan.image(&reference, set)?);
    }
    let mut entries = Vec::new();
    for (revision, change, doc) in documents {
        let thumb = doc
            .card_thumbnail(&images)
            .map_err(|e| editorial::invalid(&e.to_string()))?;
        entries.push(entry(
            &revision,
            change,
            &doc,
            terms.card_terms(binding, &revision.revision_id)?,
            thumb,
        ));
    }
    let mut collections = collections::Collections::new();
    let mut updates = Vec::new();
    if local == "/" || local.starts_with(&format!("{}/", super::super::ARCHIVES)) {
        let rows: Vec<Collection> = conn
            .query("SELECT kind,bucket,pages FROM publication_collections WHERE kind='archive'")
            .select_as()
            .await?;
        for row in rows {
            collections.insert((row.kind.clone(), row.bucket.clone()), row);
        }
        archives(
            &mut plan,
            &changes,
            &entries,
            &mut collections,
            &mut updates,
        )
        .await?;
        if local == "/" {
            let mut cards = sections::home(&plan, &entries, &ids).await?;
            for list in cards.values_mut() {
                plan.presentation.preview_cards(list)?
            }
            plan.presentation.sections = cards;
            let latest = latest_posts(latest_entries(conn, &ids, 10).await?, &entries);
            return render::collection(
                "Home",
                &absolute(binding, &route),
                &latest,
                &archive_navigation(binding, &collections, plan.presentation.labels()),
                &plan.presentation,
                true,
            );
        }
    } else {
        for picture in images.values_mut() {
            plan.presentation.preview_picture(picture)?
        }
        terms
            .archives(
                &mut plan,
                &entries,
                &ids,
                &images,
                &mut collections,
                &mut updates,
            )
            .await?;
    }
    match plan.artifacts.remove(&route) {
        Some(Artifact::Html(html)) => Ok(html),
        _ => Err(editorial::invalid("collection_not_found")),
    }
}
