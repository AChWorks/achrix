// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{media::REPRESENTATION_PROFILE, sites::binding::normalize_path};
use laravel::db::Transaction;
use percent_encoding::percent_decode_str;
use std::collections::BTreeSet;

#[derive(db::FromRow)]
pub(super) struct Record {
    request_digest: String,
    pub(super) response: Value,
}

fn conflict(reason: &str) -> laravel::Error {
    laravel::abort_with(409, reason.to_owned())
}

#[derive(Serialize)]
enum Change {
    Save(Box<Save>),
    Move(Move),
    Retire(Delete, bool),
}
impl Change {
    fn parse(op: &str, input: Value) -> Result<Self> {
        match op {
            "taxonomy_save" => Ok(Self::Save(Box::new(parse(input)?))),
            "taxonomy_move" => Ok(Self::Move(parse(input)?)),
            "taxonomy_delete" => Ok(Self::Retire(parse(input)?, false)),
            "taxonomy_merge" => {
                let Merge {
                    operation_id,
                    term_id,
                    expected_head,
                    replacement_id,
                    children_parent_id,
                } = parse(input)?;
                Ok(Self::Retire(
                    Delete {
                        operation_id,
                        term_id,
                        expected_head,
                        replacement_id: Some(replacement_id),
                        children_parent_id,
                    },
                    true,
                ))
            }
            _ => Err(laravel::abort(404)),
        }
    }

    fn keys(&self) -> (&str, &str, Option<&str>) {
        match self {
            Self::Save(c) => (&c.operation_id, &c.term_id, c.expected_head.as_deref()),
            Self::Move(c) => (&c.operation_id, &c.term_id, Some(&c.expected_head)),
            Self::Retire(c, _) => (&c.operation_id, &c.term_id, Some(&c.expected_head)),
        }
    }
}

fn slug(input: &str) -> Result<String> {
    let relative = input.strip_prefix('/').unwrap_or(input);
    let path =
        normalize_path(&format!("/{relative}")).map_err(|_| invalid("taxonomy_invalid_slug"))?;
    if path == "/" {
        return Err(invalid("taxonomy_invalid_slug"));
    }
    Ok(path[1..].into())
}

fn search_key(name: &str, slug: &str, aliases: &[String]) -> String {
    let decoded = percent_decode_str(slug).decode_utf8_lossy();
    [name, slug, &decoded]
        .into_iter()
        .chain(aliases.iter().map(String::as_str))
        .map(fold)
        .collect::<Vec<_>>()
        .join("\n")
}

fn clean_aliases(name: &str, aliases: Vec<String>) -> Result<Vec<String>> {
    let mut keys = BTreeSet::from([fold(name)]);
    let mut result = Vec::new();
    for alias in aliases {
        let key = fold(&alias);
        if key.is_empty() || alias.contains('\0') {
            return Err(invalid("taxonomy_invalid_name"));
        }
        if keys.insert(key) {
            result.push(alias.trim().to_owned());
        }
    }
    Ok(result)
}

#[derive(db::FromRow)]
struct Head {
    term_id: String,
    kind: String,
    head_revision: String,
    parent_id: Option<String>,
    name: String,
    slug: String,
    description: String,
    aliases: Value,
    seo_title: String,
    seo_description: String,
    noindex: bool,
    image_id: Option<String>,
    image_revision: Option<String>,
    retired: bool,
    replacement_id: Option<String>,
}

async fn get(tx: &mut Transaction<'_>, term: &str) -> Result<Option<Head>> {
    db::query!(tx,r"
        SELECT t.id::text AS term_id,t.kind,t.head_revision::text AS head_revision,
            r.parent_id::text AS parent_id,r.name,r.slug,r.description,r.aliases,
            r.seo_title,r.seo_description,r.noindex,r.image_id::text AS image_id,
            r.image_revision::text AS image_revision,r.retired,r.replacement_id::text AS replacement_id
        FROM taxonomy_terms t JOIN taxonomy_revisions r ON r.id=t.head_revision
        WHERE t.id={term}::uuid
    ").select_one_as().await
}

async fn write(tx: &mut Transaction<'_>, h: Head, key: &str) -> Result<String> {
    let revision = Uuid::new_v4().to_string();
    let Head {
        term_id,
        parent_id,
        name,
        slug,
        description,
        aliases,
        seo_title,
        seo_description,
        noindex,
        image_id,
        image_revision,
        retired,
        replacement_id,
        ..
    } = h;
    let aliases = clean_aliases(&name, serde_json::from_value(aliases)?)?;
    let search = search_key(&name, &slug, &aliases);
    let aliases = serde_json::to_value(aliases)?;
    db::query!(tx,r"
        INSERT INTO taxonomy_revisions(id,term_id,parent_id,name,slug,description,aliases,search_key,seo_title,
            seo_description,noindex,image_id,image_revision,retired,replacement_id,actor_key)
        VALUES({revision}::uuid,{term_id}::uuid,{parent_id}::uuid,{name},{slug},{description},{aliases}::jsonb,
            {search},{seo_title},{seo_description},{noindex},{image_id}::uuid,{image_revision}::uuid,
            {retired},{replacement_id}::uuid,{key})
    ").statement().await?;
    db::query!(
        tx,
        "UPDATE taxonomy_terms SET head_revision={revision}::uuid WHERE id={term_id}::uuid"
    )
    .statement()
    .await?;
    Ok(revision)
}

/// Follow ancestors iteratively in PostgreSQL under the serialized site
/// mutation gate. Siblings can be relocated as a set using the same check.
async fn parent(
    tx: &mut Transaction<'_>,
    term: &str,
    kind: &str,
    target: Option<&str>,
) -> Result<Option<String>> {
    let Some(target) = target else {
        return Ok(None);
    };
    let target = id(target)?;
    if kind != "category" {
        return Err(invalid("taxonomy_invalid_parent"));
    }
    if term == target {
        return Err(invalid("taxonomy_cycle"));
    }
    #[derive(db::FromRow)]
    struct Ancestors {
        found: bool,
        cycle: bool,
    }
    let path:Ancestors=db::query!(tx,r"
        WITH RECURSIVE ancestors(id,parent_id) AS (
            SELECT t.id,r.parent_id FROM taxonomy_terms t JOIN taxonomy_revisions r ON r.id=t.head_revision
            WHERE t.id={target}::uuid AND t.kind='category' AND NOT r.retired
            UNION
            SELECT t.id,r.parent_id FROM ancestors a JOIN taxonomy_terms t ON t.id=a.parent_id
            JOIN taxonomy_revisions r ON r.id=t.head_revision
        )
        SELECT EXISTS(SELECT 1 FROM ancestors) AS found,
               EXISTS(SELECT 1 FROM ancestors WHERE id={term}::uuid) AS cycle
    ").select_one_as().await?.ok_or_else(||invalid("taxonomy_invalid_parent"))?;
    if !path.found {
        return Err(invalid("taxonomy_invalid_parent"));
    }
    if path.cycle {
        return Err(invalid("taxonomy_cycle"));
    }
    Ok(Some(target))
}

async fn save(
    tx: &mut Transaction<'_>,
    actor: &Principal,
    site: Uuid,
    term: &str,
    s: Save,
    old: Option<Head>,
) -> Result<Head> {
    let kind = s.kind.label();
    if old.as_ref().is_some_and(|h| h.kind != kind) {
        return Err(conflict("taxonomy_head_conflict"));
    }
    if fold(&s.name).is_empty() || s.name.contains('\0') {
        return Err(invalid("taxonomy_invalid_name"));
    }
    if [&s.description, &s.seo_title, &s.seo_description]
        .iter()
        .any(|s| s.contains('\0'))
    {
        return Err(invalid("taxonomy_invalid_request"));
    }
    let slug = slug(&s.slug)?;
    // Compare canonical paths, never the search fold. Similar labels may
    // have different meanings. The hash index is only an accelerator.
    if db::query!(tx,r"
        SELECT EXISTS(SELECT 1 FROM taxonomy_terms t JOIN taxonomy_revisions r ON r.id=t.head_revision
            WHERE t.kind={kind} AND t.id<>{term}::uuid AND NOT r.retired
            AND hashtext(r.slug)=hashtext({slug}) AND r.slug={slug})
    ").scalar::<bool>().await?==Some(true){
        return Err(conflict("taxonomy_slug_conflict"));
    }
    let parent_id = parent(tx, term, kind, s.parent_id.as_deref()).await?;
    let image_id = s.image_id.as_deref().map(id).transpose()?;
    let image_revision = s.image_revision.as_deref().map(id).transpose()?;
    if image_id.is_some() != image_revision.is_some() {
        return Err(invalid("taxonomy_invalid_image"));
    }
    if let (Some(media), Some(source)) = (&image_id, &image_revision) {
        if !old
            .as_ref()
            .is_some_and(|h| h.image_id == image_id && h.image_revision == image_revision)
        {
            accounts::authorize_site(actor, site, SiteCapability::ManageMedia).await?;
        }
        if db::query!(tx,r"
            SELECT EXISTS(SELECT 1 FROM media_sources s JOIN media_representations r ON r.source_id=s.id
                WHERE s.media_id={media}::uuid AND s.id={source}::uuid AND r.profile={REPRESENTATION_PROFILE})
        ").scalar::<bool>().await?!=Some(true){
            return Err(invalid("taxonomy_invalid_image"));
        }
    }
    if old.is_none() {
        // The composite head FK is deferred until the initial revision is saved.
        db::query!(tx,"INSERT INTO taxonomy_terms(id,kind,head_revision) VALUES({term}::uuid,{kind},{term}::uuid)").statement().await?;
    }
    Ok(Head {
        term_id: term.to_owned(),
        kind: kind.into(),
        head_revision: String::new(),
        parent_id,
        name: s.name.trim().to_owned(),
        slug,
        description: s.description,
        aliases: serde_json::to_value(s.aliases)?,
        seo_title: s.seo_title,
        seo_description: s.seo_description,
        noindex: s.noindex.unwrap_or(s.kind == Kind::Tag),
        image_id,
        image_revision,
        retired: false,
        replacement_id: None,
    })
}

async fn retire(
    tx: &mut Transaction<'_>,
    mut old: Head,
    d: Delete,
    merge: bool,
    key: &str,
) -> Result<Head> {
    let replacement = d.replacement_id.as_deref().map(id).transpose()?;
    if let Some(target) = &replacement {
        let mut next = get(tx, target)
            .await?
            .filter(|h| !h.retired && h.kind == old.kind && h.term_id != old.term_id)
            .ok_or_else(|| invalid("taxonomy_invalid_replacement"))?;
        if merge {
            let mut aliases: Vec<String> = serde_json::from_value(next.aliases)?;
            aliases.push(old.name.clone());
            aliases.extend(serde_json::from_value::<Vec<String>>(old.aliases.clone())?);
            next.aliases = serde_json::to_value(aliases)?;
            write(tx, next, key).await?;
        }
    }
    if old.kind == "category" {
        let to = match d.children_parent_id.as_deref() {
            Some("") => None,
            Some(target) => Some(target),
            None => replacement.as_deref().or(old.parent_id.as_deref()),
        };
        let term = &old.term_id;
        let to = parent(tx, term, &old.kind, to).await?;
        // Never mutate historical rows or post revisions when a term retires.
        db::query!(tx,r"
            WITH moved AS (
                INSERT INTO taxonomy_revisions(id,term_id,parent_id,name,slug,description,aliases,search_key,
                    seo_title,seo_description,noindex,image_id,image_revision,retired,replacement_id,actor_key)
                SELECT gen_random_uuid(),t.id,{to}::uuid,r.name,r.slug,r.description,r.aliases,r.search_key,
                    r.seo_title,r.seo_description,r.noindex,r.image_id,r.image_revision,false,NULL,{key}
                FROM taxonomy_terms t JOIN taxonomy_revisions r ON r.id=t.head_revision
                WHERE r.parent_id={term}::uuid AND NOT r.retired
                RETURNING term_id,id
            )
            UPDATE taxonomy_terms t SET head_revision=m.id FROM moved m WHERE t.id=m.term_id
        ").statement().await?;
    } else if d
        .children_parent_id
        .as_deref()
        .is_some_and(|s| !s.is_empty())
    {
        return Err(invalid("taxonomy_invalid_parent"));
    }
    old.retired = true;
    old.replacement_id = replacement;
    Ok(old)
}

pub(super) async fn mutate(actor: &Principal, site: Uuid, op: &str, input: Value) -> Result<Value> {
    accounts::authorize_site(actor, site, SiteCapability::TaxonomyManage).await?;
    let change = Change::parse(op, input)?;
    // Hash the typed operation. The transport's object field order and
    // spelling out a default must not turn a retry into a distinct request.
    let digest = crate::digest::bytes(&serde_json::to_vec(&change)?);
    let (operation, term, expected) = change.keys();
    let operation = id(operation)?;
    let term = id(term)?;
    let expected = expected.map(id).transpose()?;
    let key = accounts::site_actor_key(actor);
    let connection = accounts::site_connection(site).await?;
    connection.transaction(async |_, tx| {
        accounts::admit_site_mutation(actor, site, SiteCapability::TaxonomyManage).await?;
        let retained: Option<Record> = db::query!(tx,
            "SELECT request_digest,response FROM taxonomy_receipts WHERE actor_key={key} AND operation_id={operation}::uuid"
        ).select_one_as().await?;
        if let Some(record) = retained {
            return if record.request_digest == digest {
                Ok(record.response)
            } else {
                Err(conflict("taxonomy_operation_conflict"))
            };
        }
        let old = get(tx, &term).await?;
        if old.as_ref().map(|h| &h.head_revision) != expected.as_ref() || old.as_ref().is_some_and(|h| h.retired) {
            return Err(conflict("taxonomy_head_conflict"));
        }
        let head = match change {
            Change::Save(s) => save(tx, actor, site, &term, *s, old).await?,
            Change::Move(m) => {
                let mut h = old.ok_or_else(|| conflict("taxonomy_head_conflict"))?;
                if h.kind != "category" { return Err(invalid("taxonomy_invalid_parent")); }
                h.parent_id = parent(tx, &term, &h.kind, m.parent_id.as_deref()).await?;
                h
            }
            Change::Retire(d, merge) => {
                let h = old.ok_or_else(|| conflict("taxonomy_head_conflict"))?;
                retire(tx, h, d, merge, &key).await?
            }
        };
        let revision_id = write(tx, head, &key).await?;
        let saved = Saved { operation_id: operation.clone(), term_id: term, revision_id };
        let response = serde_json::to_value(saved)?;
        db::query!(tx, r"
            INSERT INTO taxonomy_receipts(actor_key,operation_id,request_digest,response)
            VALUES({key},{operation}::uuid,{digest},{response}::jsonb)
        ").statement().await?;
        Ok(response)
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_retry_ignores_field_order_and_omitted_defaults() {
        let digest = |request| {
            let change = Change::parse("taxonomy_save", request).unwrap();
            crate::digest::bytes(&serde_json::to_vec(&change).unwrap())
        };
        let a = serde_json::json!({"operation_id":"op","term_id":"t","kind":"category","name":"A","slug":"one"});
        let b = serde_json::json!({"name":"A","term_id":"t","slug":"one","kind":"category","operation_id":"op","aliases":[]});
        assert_eq!(digest(a.clone()), digest(b));
        let mut edited = a.clone();
        edited["name"] = "B".into();
        assert_ne!(digest(a), digest(edited));
    }
    #[test]
    fn aliases_are_non_destructive_and_discoverable() {
        let aliases = clean_aliases(
            "هوش مصنوعی",
            vec!["هوش‌مصنوعي".into(), " AI ".into(), "ai".into()],
        )
        .unwrap();
        assert_eq!(aliases, ["AI"]);
        assert!(search_key("name", "%DA%A9", &aliases).contains("ک"));
        assert!(clean_aliases("name", vec![" ".into()]).is_err());
    }
    #[test]
    fn relative_nested_slug_uses_site_path_validation() {
        assert_eq!(slug("/آزمایش/AI/").unwrap(), slug("آزمایش/AI").unwrap());
        for v in ["", "/", "//a", "a/%2F", "a/..", "a?b", "a#b"] {
            assert!(slug(v).is_err(), "{v}");
        }
    }
}
