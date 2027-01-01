// SPDX-License-Identifier: MPL-2.0
//! Site-owned redirects and on-demand checks of confirmed public output.
use super::*;
use crate::sites::binding::normalize_path;
use settings::Redirect;
use url::{Position, Url};

pub(super) const OWNER: &str = "settings:redirect";

// The tree key distinguishes /old and /old/, even though both resolve to
// the same binding. Canonicalize aliases before ownership and loop checks.
fn exact(path: &str) -> Result<String> {
    let mut normalized = normalize_path(path)?;
    if normalized != "/" && path.ends_with('/') {
        normalized.push('/');
    }
    Ok(normalized)
}

fn invalid() -> Error {
    editorial::invalid("invalid_public_redirect")
}

fn destination(binding: &Binding, value: &str) -> Result<String> {
    if value.chars().any(char::is_control) || value.contains('\\') {
        return Err(invalid());
    }
    let url = if value.starts_with('/') {
        let end = value.find(['?', '#']).unwrap_or(value.len());
        let path = exact(&value[..end]).map_err(|_| invalid())?;
        Url::parse(&format!(
            "{}{}",
            absolute(binding, &path_at(binding, &path)),
            &value[end..]
        ))
    } else {
        Url::parse(value)
    }
    .map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    if url.origin().ascii_serialization() != binding.origin() {
        return Ok(url.to_string());
    }
    let path = exact(url.path()).map_err(|_| invalid())?;
    let Some(local) = path
        .strip_prefix(binding.base_path().trim_end_matches('/'))
        .filter(|p| p.starts_with('/'))
    else {
        // An explicit URL on a sibling mount is external to this site, just
        // like one on another hostname. It does not own the target route.
        return Ok(url.to_string());
    };
    Ok(format!("{}{}", local, &url[Position::AfterPath..]))
}

fn split(target: &str) -> (&str, &str) {
    target.split_at(target.find(['?', '#']).unwrap_or(target.len()))
}

pub(in crate::publication) fn normalize(
    binding: &Binding,
    rules: &[Redirect],
) -> Result<Vec<Redirect>> {
    let mut sources = BTreeSet::new();
    let mut result = Vec::with_capacity(rules.len());
    for rule in rules {
        let source = exact(&rule.source).map_err(|_| invalid())?;
        if source == "/" || !sources.insert(source.clone()) {
            return Err(invalid());
        }
        result.push(Redirect {
            source,
            target: destination(binding, &rule.target)?,
        });
    }
    // Resolve a batch of redirects to one hop, without limiting chain
    // depth or recursing. A later fragment takes precedence, otherwise a
    // browser carries the previous fragment through a permanent redirect.
    let mut edges = result
        .iter()
        .map(|r| (r.source.clone(), r.target.clone()))
        .collect::<BTreeMap<_, _>>();
    let mut done = BTreeMap::new();
    for rule in &mut result {
        let mut path = rule.source.clone();
        let mut stack = Vec::new();
        while let Some(target) = edges.remove(&path) {
            let next = split(&target).0.to_owned();
            stack.push((path, target));
            path = next;
        }
        if sources.contains(&path) && !done.contains_key(&path) {
            return Err(invalid());
        }
        while let Some((source, target)) = stack.pop() {
            let final_url = match done.get(split(&target).0) {
                Some(next) => {
                    let mut next = String::clone(next);
                    if !next.contains('#')
                        && let Some(at) = target.find('#')
                    {
                        next.push_str(&target[at..]);
                    }
                    next
                }
                None => target,
            };
            done.insert(source, final_url);
        }
        rule.target = done[&rule.source].clone();
    }
    Ok(result)
}

// A deeper binding may now shadow a prior rule. Retire only the
// originating site's retained alias, without acquiring a new public claim.
// validate_routes still checks the exact owner in that site's route table.
fn retire(plan: &mut Plan<'_>, path: String) -> Result<()> {
    if let Some(base) = plan.base {
        match plan.tree.retained_artifact(base, &path)? {
            RetainedArtifact::Redirect(_) => {
                return plan.record(path, OWNER.into(), Artifact::Gone);
            }
            RetainedArtifact::Gone => return Ok(()),
            RetainedArtifact::Body { .. } => {
                return Err(conflict("publication_route_already_owned"));
            }
        }
    }
    plan.add(path, OWNER.into(), Artifact::Gone)
}

pub(super) async fn project(
    plan: &mut Plan<'_>,
    settings: &Settings,
    prior: &Settings,
    rebuilding: bool,
) -> Result<()> {
    if settings.redirects.is_empty() && prior.redirects.is_empty() {
        return Ok(());
    }
    let rules = normalize(&plan.binding, &settings.redirects)?;
    let mut old = prior
        .redirects
        .iter()
        .map(|r| (&r.source, &r.target))
        .collect::<BTreeMap<_, _>>();
    let mut changed = Vec::new();
    let mut requested = BTreeSet::new();
    let unchanged_claims = !rebuilding
        && plan.base.is_some()
        && state(plan.conn).await?.claim_identity.as_deref()
            == Some(plan.claims.identity()?.as_str());
    for rule in &rules {
        let same = old.remove(&rule.source) == Some(&rule.target);
        let local = rule
            .target
            .starts_with('/')
            .then(|| path_at(&plan.binding, split(&rule.target).0));
        // A new nested claim can change ownership even when this rule and
        // the destination bytes did not change.
        let projected = local.as_ref().is_some_and(|p| plan.routes.contains_key(p));
        if unchanged_claims && same && !projected {
            continue;
        }
        let source = path_at(&plan.binding, &rule.source);
        let claim = verify_route(plan.site, &plan.claims, &source).and_then(|()| {
            if let Some(path) = &local {
                verify_route(plan.site, &plan.claims, path)?;
            }
            Ok(())
        });
        if same && claim.is_err() {
            if rebuilding {
                // A transferred generation has no local base. Only the
                // confirmed prior rule may leave a non-serving tombstone.
                plan.record(source, OWNER.into(), Artifact::Gone)?;
            } else {
                retire(plan, source)?;
            }
            continue;
        }
        claim?;
        if !rebuilding
            && !projected
            && let Some(path) = &local
        {
            requested.insert(path.clone());
        }
        changed.push((rule, local, same));
    }
    for source in old.keys() {
        retire(plan, path_at(&plan.binding, source))?;
    }
    // Only unchanged destinations of new rules need a retained lookup.
    let retained = retained_routes(plan.conn, &requested).await?;
    for (rule, local, same) in changed {
        let artifact = match local {
            None => Artifact::Redirect(rule.target.clone()),
            Some(path) => {
                let suffix = split(&rule.target).1;
                let route = plan.routes.get(&path).or_else(|| retained.get(&path));
                match route {
                    Some(r) if r.status == "active" => {
                        Artifact::Redirect(format!("{}{suffix}", absolute(&plan.binding, &path)))
                    }
                    // Content and taxonomy redirects point directly at the
                    // active owner. Follow subsequent renames in one hop.
                    Some(r) if r.status == "redirect" && r.owner_key != OWNER => {
                        let target = r.target.as_deref().ok_or_else(invalid)?;
                        Artifact::Redirect(format!("{target}{suffix}"))
                    }
                    // Never block a withdrawal or keep redirecting to it.
                    _ if same => Artifact::Gone,
                    _ => return Err(conflict("publication_redirect_target_missing")),
                }
            }
        };
        plan.add(path_at(&plan.binding, &rule.source), OWNER.into(), artifact)?;
    }
    Ok(())
}

async fn retained_routes(
    conn: &db::Connection,
    requested: &BTreeSet<String>,
) -> Result<BTreeMap<String, Route>> {
    let mut retained = BTreeMap::new();
    if !requested.is_empty() {
        let paths = serde_json::to_value(requested)?;
        let rows: Vec<Route> = db::query!(
            conn,
            "SELECT r.route,r.owner_key,r.status,r.target
            FROM jsonb_array_elements_text({paths}::jsonb) AS sites(path)
            JOIN publication_routes r ON r.route=sites.path"
        )
        .select_as()
        .await?;
        for row in rows {
            retained.insert(row.route.clone(), row);
        }
    }
    Ok(retained)
}

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum MenuTarget {
    Home,
    Published,
    /// Selected content targets this path but is not live there yet.
    Pending,
    /// The current page or redirect belongs to content queued for withdrawal.
    Withdrawing,
    Missing,
    Unchecked,
}

#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct MenuCheck {
    href: String,
    status: MenuTarget,
}

/// Overlay the full content queue, independently of the displayed review page.
/// Only a batch reviewer may consult it. A settings reuse proposal must not
/// disclose another grant's unpublished destinations.
async fn content_targets(
    conn: &db::Connection,
    binding: &Binding,
    routes: &BTreeMap<String, Route>,
    paths: &BTreeSet<String>,
) -> Result<BTreeMap<String, MenuTarget>> {
    #[derive(db::FromRow)]
    struct Target {
        owner_key: String,
        route: Option<String>,
    }
    // Only return queued destinations mentioned by this menu or withdrawals
    // of their recorded owners (including earlier addresses that redirect).
    let base = binding.base_path().trim_end_matches('/');
    let local = serde_json::to_value(
        paths
            .iter()
            .filter_map(|p| p.strip_prefix(base))
            .collect::<Vec<_>>(),
    )?;
    let owners = serde_json::to_value(
        routes
            .values()
            .map(|r| &r.owner_key)
            .collect::<BTreeSet<_>>(),
    )?;
    let targets: Vec<Target> = db::query!(
        conn,
        "SELECT 'content:'||p.content_id::text AS owner_key,r.route
         FROM publication_content p LEFT JOIN editorial_revisions r ON r.id=p.intended_revision
         WHERE p.dirty AND (r.route IN (SELECT jsonb_array_elements_text({local}::jsonb))
            OR (p.intended_revision IS NULL AND 'content:'||p.content_id::text IN
                (SELECT jsonb_array_elements_text({owners}::jsonb))))"
    )
    .select_as()
    .await?;
    let mut result = BTreeMap::new();
    let mut withdrawing = BTreeSet::new();
    for target in targets {
        if let Some(route) = target.route {
            // Revisions store normalized site-local paths. Retained route
            // keys already include the public binding's mount.
            let path = path_at(binding, &route);
            if routes
                .get(&path)
                .is_none_or(|r| r.owner_key == target.owner_key && r.status != "active")
            {
                result.insert(path, MenuTarget::Pending);
            }
        } else {
            withdrawing.insert(target.owner_key);
        }
    }
    for (path, route) in routes {
        if matches!(route.status.as_str(), "active" | "redirect")
            && withdrawing.contains(&route.owner_key)
        {
            result.insert(path.clone(), MenuTarget::Withdrawing);
        }
    }
    Ok(result)
}

/// Advisory only. Never fetch a supplied URL or probe another mount.
/// The home page is generated on first apply.
pub(in crate::publication) async fn menu_checks(
    conn: &db::Connection,
    site: Uuid,
    binding: &Binding,
    claims: &OriginClaims,
    menus: &[settings::Menu],
    include_queue: bool,
) -> Result<Vec<MenuCheck>> {
    if menus.is_empty() {
        return Ok(Vec::new());
    }
    let base = Url::parse(&format!("{}/", binding.address().trim_end_matches('/')))?;
    let home = path_at(binding, "/");
    let mut paths = BTreeMap::new();
    let mut links: Vec<_> = menus.iter().flat_map(|m| &m.links).collect();
    while let Some(link) = links.pop() {
        links.extend(&link.children);
        paths.entry(&link.href).or_insert_with(|| {
            let url = base.join(&link.href).ok()?;
            if url.origin() != base.origin() {
                return None;
            }
            let path = exact(url.path()).ok()?;
            verify_route(site, claims, &path).ok()?;
            Some(path)
        });
    }
    let requested: BTreeSet<_> = paths.values().flatten().cloned().collect();
    let routes = retained_routes(conn, &requested).await?;
    let queued = if include_queue && !requested.is_empty() {
        content_targets(conn, binding, &routes, &requested).await?
    } else {
        BTreeMap::new()
    };
    Ok(paths
        .into_iter()
        .map(|(href, path)| {
            let status = match path {
                None => MenuTarget::Unchecked,
                Some(path) if path == home => MenuTarget::Home,
                Some(path) if queued.contains_key(&path) => queued[&path],
                Some(path)
                    if routes
                        .get(&path)
                        .is_some_and(|r| matches!(r.status.as_str(), "active" | "redirect")) =>
                {
                    MenuTarget::Published
                }
                Some(_) => MenuTarget::Missing,
            };
            MenuCheck {
                href: href.clone(),
                status,
            }
        })
        .collect())
}

#[derive(schemars::JsonSchema, Serialize, Default)]
#[schemars(transform = crate::schema::portable_integers)]
pub(crate) struct Report {
    generation: String,
    pages_checked: usize,
    /// Source path to broken same-site paths. No queries or fragments.
    broken_links: BTreeMap<String, BTreeSet<String>>,
    /// Published content without a link from another public HTML page.
    orphan_pages: Vec<String>,
    duplicate_titles: Vec<Vec<String>>,
    duplicate_descriptions: Vec<Vec<String>>,
    duplicate_canonicals: Vec<Vec<String>>,
    record_missing: bool,
    /// Null when disabled or unavailable.
    missing_paths: Option<BTreeMap<String, u64>>,
}

#[derive(Default)]
struct Index {
    incoming: BTreeSet<String>,
    titles: BTreeMap<String, Vec<String>>,
    descriptions: BTreeMap<String, Vec<String>>,
    canonicals: BTreeMap<String, Vec<String>>,
    report: Report,
}

fn record(values: &mut BTreeMap<String, Vec<String>>, text: &str, path: &str) {
    if !text.trim().is_empty() {
        values
            .entry(text.to_owned())
            .or_default()
            .push(path.to_owned());
    }
}

fn comparable(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn duplicates(values: BTreeMap<String, Vec<String>>) -> Vec<Vec<String>> {
    values.into_values().filter(|v| v.len() > 1).collect()
}

struct Scan {
    site: Uuid,
    binding: Binding,
    claims: OriginClaims,
    routes: BTreeMap<String, Route>,
}

impl Scan {
    fn inspect(&self, index: &mut Index, path: &str, html: &str) -> Result<()> {
        use scraper::{Html, Selector};
        use std::sync::LazyLock;
        static SELECT: LazyLock<Selector> = LazyLock::new(|| {
            Selector::parse(
                "head title, head meta[name][content], head link[rel][href],
                 a[href], area[href], img[src], source[src], video[src], audio[src], script[src]",
            )
            .expect("static diagnostics selector")
        });
        let document = Html::parse_document(html);
        let url = Url::parse(&absolute(&self.binding, path))
            .map_err(|_| Error::msg("Invalid public document address"))?;
        let mut title = None;
        let mut description = None;
        let mut canonical = None;
        index.report.pages_checked += 1;
        for node in document.select(&SELECT) {
            let el = node.value();
            match el.name() {
                "title" => {
                    title.get_or_insert_with(|| comparable(&node.text().collect::<String>()));
                    continue;
                }
                "meta" => {
                    if el
                        .attr("name")
                        .is_some_and(|name| name.eq_ignore_ascii_case("description"))
                    {
                        description.get_or_insert_with(|| {
                            comparable(el.attr("content").unwrap_or_default())
                        });
                    }
                    continue;
                }
                "link" => {
                    if el.attr("rel").is_some_and(|rel| {
                        rel.split_whitespace()
                            .any(|token| token.eq_ignore_ascii_case("canonical"))
                    }) && let Some(address) =
                        el.attr("href").and_then(|href| url.join(href).ok())
                    {
                        canonical.get_or_insert_with(|| address.to_string());
                    }
                    continue;
                }
                _ => {}
            }
            let Some(link) = el
                .attr("href")
                .or_else(|| el.attr("src"))
                .and_then(|href| url.join(href).ok())
            else {
                continue;
            };
            if link.origin() != url.origin() {
                continue;
            }
            let Ok(target) = exact(link.path()) else {
                index.broken(path, link.path());
                continue;
            };
            // A sibling public site or management binding isn't part of
            // this generation, even when it shares the HTTP origin.
            if verify_route(self.site, &self.claims, &target).is_err() {
                continue;
            }
            let Some(route) = self.routes.get(&target) else {
                index.broken(path, &target);
                continue;
            };
            if !matches!(el.name(), "a" | "area") {
                continue;
            }
            let resolved = if let Some(location) = &route.target {
                let Some(local) = Url::parse(location)
                    .ok()
                    .filter(|u| u.origin() == url.origin())
                else {
                    continue;
                };
                exact(local.path())?
            } else {
                target
            };
            if resolved != path {
                index.incoming.insert(resolved);
            }
        }
        record(
            &mut index.titles,
            title.as_deref().unwrap_or_default(),
            path,
        );
        record(
            &mut index.descriptions,
            description.as_deref().unwrap_or_default(),
            path,
        );
        record(
            &mut index.canonicals,
            canonical.as_deref().unwrap_or_default(),
            path,
        );
        Ok(())
    }

    fn run(&self, tree: &Tree, root: Uuid) -> Result<Report> {
        let mut index = Index::default();
        for (path, route) in &self.routes {
            if route.status != "active"
                || route.owner_key.starts_with("media:")
                || route.owner_key.starts_with("theme:")
            {
                continue;
            }
            if let RetainedArtifact::Body {
                suffix: "html",
                path: file,
                ..
            } = tree.retained_artifact(root, path)?
            {
                self.inspect(&mut index, path, &std::fs::read_to_string(file)?)?;
            }
        }
        Ok(index.finish(&self.routes))
    }
}

impl Index {
    fn broken(&mut self, path: &str, target: &str) {
        self.report
            .broken_links
            .entry(path.to_owned())
            .or_default()
            .insert(target.to_owned());
    }
    fn finish(mut self, routes: &BTreeMap<String, Route>) -> Report {
        self.report.orphan_pages = routes
            .values()
            .filter(|r| {
                r.status == "active"
                    && r.owner_key.starts_with("content:")
                    && !self.incoming.contains(&r.route)
            })
            .map(|r| r.route.clone())
            .collect();
        self.report.duplicate_titles = duplicates(self.titles);
        self.report.duplicate_descriptions = duplicates(self.descriptions);
        self.report.duplicate_canonicals = duplicates(self.canonicals);
        self.report
    }
}

fn unknown() -> Error {
    conflict("publication_generation_unknown")
}

pub(crate) async fn diagnostics(actor: &Principal, site: Uuid) -> Result<Report> {
    accounts::authorize_site(actor, site, SiteCapability::Publish).await?;
    let lease = crate::lifecycle::site_operation_lease(site).await?;
    let path = root(site)?.ok_or_else(unknown)?;
    let readers = File::open(&path)?;
    crate::execution::wait_for_lock(|| readers.try_lock_shared()).await?;
    let tree = Tree::open(path.clone())?;
    let root = tree.active()?.ok_or_else(unknown)?;
    let work = crate::execution::acquire(site, "publication-diagnostics").await;
    let (scan, generation, record_missing) =
        accounts::read_site(actor, site, SiteCapability::Publish, async |conn| {
            let s = state(conn).await?;
            let generation = s.active_generation.ok_or_else(unknown)?;
            let binding = active_binding(conn, &generation).await?;
            let prepared = conn
                .query("SELECT EXISTS(SELECT 1 FROM publication_operations WHERE state='prepared')")
                .scalar::<bool>()
                .await?;
            if optional_id(s.root_id)? != Some(root)
                || settings::binding(site).await? != binding
                || prepared != Some(false)
            {
                return Err(unknown());
            }
            let claims =
                OriginClaims::load(laravel::config().section::<Topology>(), binding.origin())
                    .await?;
            let record_missing = settings::value(conn, s.settings_revision.as_deref())
                .await?
                .record_missing;
            let rows: Vec<Route> = conn.query(
                "SELECT route,owner_key,status,target FROM publication_routes WHERE status<>'gone'"
            ).select_as().await?;
            let routes = rows.into_iter().map(|r| (r.route.clone(), r)).collect();
            Ok((
                Scan {
                    site,
                    binding,
                    claims,
                    routes,
                },
                generation,
                record_missing,
            ))
        })
        .await?;
    // Use the same reader lease as serving. Do not pin a database
    // connection or prevent activation while parsing potentially large sites.
    let report = work
        .run(move || -> Result<Report> {
            let _guard = (lease, readers);
            if tree.active()? != Some(root) {
                return Err(unknown());
            }
            let mut report = scan.run(&tree, root)?;
            report.generation = generation;
            report.record_missing = record_missing;
            if record_missing {
                match super::missing_paths(&path) {
                    Ok(paths) => report.missing_paths = Some(paths),
                    Err(_) => eprintln!(
                        "Publication missing path counts unavailable: site={site} generation={}",
                        report.generation
                    ),
                }
            }
            if tree.active()? != Some(root) {
                return Err(unknown());
            }
            Ok(report)
        })
        .await??;
    // A concurrent activation can reuse the same immutable tree. Only
    // return the report if the recorded generation and authority still match.
    accounts::read_site(actor, site, SiteCapability::Publish, async |conn| {
        if state(conn).await?.active_generation.as_deref() != Some(report.generation.as_str()) {
            return Err(unknown());
        }
        Ok(report)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(source: &str, target: &str) -> Redirect {
        Redirect {
            source: source.into(),
            target: target.into(),
        }
    }

    #[test]
    fn paths_are_relative_to_the_binding_and_keep_their_exact_keys() -> Result<()> {
        let site = Binding::parse("https://site.test/blog")?;
        assert_eq!(
            normalize(
                &site,
                &[
                    rule("/%6Fld/", "https://site.test:443/blog/story?ref=1#heading"),
                    rule("/old", "/"),
                    rule("/offsite", "https://other.test/new")
                ]
            )?,
            vec![
                rule("/old/", "/story?ref=1#heading"),
                rule("/old", "/"),
                rule("/offsite", "https://other.test/new")
            ]
        );
        let moved = Binding::parse("https://new.test/news")?;
        assert_eq!(
            destination(&moved, "/story?ref=1#heading")?,
            "/story?ref=1#heading"
        );
        assert_eq!(exact("/خبر")?, exact("/%D8%AE%D8%A8%D8%B1")?);
        Ok(())
    }

    #[test]
    fn flatten_chains_and_reject_ambiguous_paths_loops_and_unsafe_locations() -> Result<()> {
        let site = Binding::parse("https://site.test/blog")?;
        for bad in [
            "/",
            "/a?b",
            "/a#b",
            "//evil.test",
            "/a/../b",
            "/a%2fb",
            "/b%0D",
        ] {
            assert!(normalize(&site, &[rule(bad, "/new")]).is_err(), "{bad}");
        }
        for bad in [
            "javascript:void(0)",
            "data:,text",
            "https://name@other.test",
            "https://x.test/\r\n",
            "//evil.test",
            "/a%2fb",
            "/old#go",
            "https://site.test/blog/%6Fld?next=2",
        ] {
            assert!(normalize(&site, &[rule("/old", bad)]).is_err(), "{bad}");
        }
        assert_eq!(
            normalize(
                &site,
                &[
                    rule("/old", "/next#part"),
                    rule("/next", "/new"),
                    rule("/new", "https://site.test/blogger/new")
                ]
            )?[0]
                .target,
            "https://site.test/blogger/new#part"
        );
        assert!(normalize(&site, &[rule("/old", "/next"), rule("/next", "/old")]).is_err());
        assert!(normalize(&site, &[rule("/old", "/next"), rule("/%6Fld", "/new")]).is_err());
        Ok(())
    }

    #[test]
    fn diagnostics_follow_public_links_and_ignore_siblings_and_query_data() -> Result<()> {
        let site = Uuid::new_v4();
        let topology = Topology::from_json(
            br#"{
            "installation_id":"10000000-0000-4000-8000-000000000001",
            "control_database_url":"postgresql://localhost/test"
        }"#,
        )?;
        let binding = Binding::parse("https://example.test/blog")?;
        let claims = OriginClaims::from_inventory(
            &topology,
            binding.origin(),
            &[catalog::Site {
                id: site.to_string(),
                public_origin: binding.origin().into(),
                public_base_path: "/blog".into(),
                management_origin: binding.origin().into(),
                management_base_path: "/blog/admin".into(),
                enabled: true,
                availability_pending: None,
                preview_origin: None,
            }],
        )?;
        let routes = ["/blog/a", "/blog/b", "/blog/old"]
            .into_iter()
            .map(|path| {
                let alias = path.ends_with("old");
                (
                    path.to_owned(),
                    Route {
                        route: path.into(),
                        owner_key: if alias {
                            OWNER.into()
                        } else {
                            format!("content:{path}")
                        },
                        status: if alias { "redirect" } else { "active" }.into(),
                        target: alias.then(|| "https://example.test/blog/b".into()),
                    },
                )
            })
            .collect();
        let scan = Scan {
            site,
            binding,
            claims,
            routes,
        };
        let mut index = Index::default();
        let head = r#"<title>نام</title><meta name="description" content="A &amp; B"><link rel="canonical" href="/blog/a">"#;
        scan.inspect(
            &mut index,
            "/blog/a",
            &format!(
                r#"{head}
            <a href="old">Old</a><a href="a">Self</a>
            <a href="missing?private=1#section">Broken</a>
            <a href="/blog/admin">Management</a><a href="/another">Sibling</a>"#
            ),
        )?;
        scan.inspect(&mut index, "/blog/b", head)?;
        let report = index.finish(&scan.routes);
        assert_eq!(report.pages_checked, 2);
        assert_eq!(
            report.broken_links,
            BTreeMap::from([("/blog/a".into(), BTreeSet::from(["/blog/missing".into()]))])
        );
        assert_eq!(report.orphan_pages, vec!["/blog/a"]);
        let shared = vec![vec!["/blog/a", "/blog/b"]];
        assert_eq!(report.duplicate_titles, shared);
        assert_eq!(report.duplicate_descriptions, shared);
        assert_eq!(report.duplicate_canonicals, shared);
        Ok(())
    }

    #[test]
    fn old_settings_have_explicit_safe_defaults() -> Result<()> {
        let settings: Settings = serde_json::from_str("{}")?;
        assert_eq!(settings, Settings::default());
        assert!(!settings.record_missing && settings.redirects.is_empty());
        Ok(())
    }
}
