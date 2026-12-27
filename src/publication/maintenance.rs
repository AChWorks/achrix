// SPDX-License-Identifier: MPL-2.0
//! Offline reader-safe reclamation of the owned immutable tree. Publication
//! and readers use different locks: ordinary activation never stops readers.
use super::{store, tree::Tree};
use crate::{
    config::topology::{Scope, Topology, parse_id},
    sites::{catalog, ownership},
};
use laravel::{Error, Result, db, task};
use std::{collections::BTreeMap, fs::File};
use uuid::Uuid;

#[derive(Debug)]
pub struct Reclaimed {
    pub retained_nodes: usize,
    pub removed_nodes: usize,
}

/// Reuse the exact logical/physical graph validation for offline capture
/// and reclamation. Capture also retains earlier non-detached roots.
async fn verify_graph(
    conn: &db::Connection,
    tree: &Tree,
    include_retired: bool,
) -> Result<BTreeMap<Uuid, BTreeMap<String, Uuid>>> {
    let state = store::state(conn).await?;
    let active = state.root_id.as_deref().map(parse_id).transpose()?;
    if state.active_generation.is_some() != active.is_some() {
        return Err(Error::msg("Active generation has no retained root"));
    }
    #[derive(db::FromRow)]
    struct Prepared {
        root_id: Option<String>,
    }
    let prepared: Option<Prepared> = conn.query("SELECT g.root_id::text AS root_id FROM publication_operations o JOIN publication_generations g ON g.id=o.generation WHERE o.state='prepared'").select_one_as().await?;
    let prepared = prepared
        .map(|row| {
            parse_id(
                row.root_id
                    .as_deref()
                    .ok_or_else(|| Error::msg("Prepared generation has no retained root"))?,
            )
        })
        .transpose()?;
    let actual = tree.active()?;
    if actual != active && (actual.is_none() || actual != prepared) {
        return Err(Error::msg(
            "Publication pointer is not a known active or prepared root",
        ));
    }
    // Cross-check exact real nodes and segment-to-child edges against the retained graph
    // while the publication lock excludes staging, activation and reclamation.
    #[derive(db::FromRow)]
    struct Live {
        id: String,
        segment: Option<String>,
        child: Option<String>,
    }
    let rows: Vec<Live> = db::query!(
        conn,
        "WITH RECURSIVE live(id) AS (
            SELECT root_id FROM publication_generations
            WHERE root_id IS NOT NULL AND ({include_retired} OR
                id=(SELECT active_generation FROM publication_state)
                OR id IN (SELECT generation FROM publication_operations WHERE state='prepared'))
            UNION SELECT e.child FROM publication_edges e JOIN live l ON l.id=e.parent
        ) SELECT l.id::text AS id,e.segment,e.child::text AS child
            FROM live l LEFT JOIN publication_edges e ON e.parent=l.id"
    )
    .select_as()
    .await?;
    let mut logical = BTreeMap::<Uuid, BTreeMap<String, Uuid>>::new();
    for row in rows {
        let children = logical.entry(parse_id(&row.id)?).or_default();
        match (row.segment, row.child) {
            (Some(segment), Some(child)) => {
                if children.insert(segment, parse_id(&child)?).is_some() {
                    return Err(Error::msg("Duplicate retained publication graph edge"));
                }
            }
            (None, None) => {}
            _ => return Err(Error::msg("Incomplete retained publication graph edge")),
        }
    }
    let roots = if include_retired {
        let values: Vec<String> = conn.query("SELECT DISTINCT root_id::text FROM publication_generations WHERE root_id IS NOT NULL").select_as().await?;
        values
            .iter()
            .map(|value| parse_id(value))
            .collect::<Result<Vec<_>>>()?
    } else {
        active.into_iter().chain(prepared).collect()
    };
    let retained = tree.reachable(roots)?;
    if retained != logical {
        return Err(Error::msg(
            "Retained publication graph differs from filesystem; no reclamation performed",
        ));
    }
    Ok(retained)
}

pub(crate) async fn verify_capture(site: Uuid) -> Result<()> {
    crate::sites::data::Data::lifecycle(site)?.read(async |conn| {
    match store::root(site)? {
        Some(root) => {
            let tree = Tree::open(root)?;
            verify_graph(conn, &tree, true).await?;
        }
        None => {
            let state = store::state(conn).await?;
            let retained = conn.query("SELECT EXISTS(SELECT 1 FROM publication_generations WHERE root_id IS NOT NULL) OR EXISTS(SELECT 1 FROM publication_operations WHERE state='prepared')").scalar::<bool>().await?;
            if state.active_generation.is_some() || retained != Some(false) {
                return Err(Error::msg(
                    "Retained publication requires its owned publication root",
                ));
            }
        }
    }
    Ok(())
    }).await
}

/// Operator-only maintenance of a verified owned site. All serving
/// processes for this root must participate in its shared directory lease.
/// Refuse a busy lease, unknown pointer, or graph discrepancy before any
/// logical or physical removal. Never hold the maintenance lock per read.
pub async fn reclaim(site: Uuid) -> Result<Reclaimed> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let scope = Scope::Site(site);
    if catalog::find(&site.to_string()).await?.is_none() {
        return Err(Error::msg("Site is not registered"));
    }
    ownership::verify_ready(topology, scope).await?;
    let path =
        store::root(site)?.ok_or_else(|| Error::msg("Publication root is not configured"))?;
    let _mutation = store::file_lock(site, path.clone()).await?;
    let readers = File::open(&path)?;
    readers.try_lock().map_err(|error| Error::msg(format!(
        "Cannot acquire exclusive publication reader lease; drain serving processes before maintenance: {error}"
    )))?;
    let tree = Tree::new(path)?;
    let conn = crate::sites::data::Data::lifecycle(site)?;
    let retained = conn
        .read(async |conn| verify_graph(conn, &tree, false).await)
        .await?;
    let nodes = tree.owned_nodes()?;
    // Retain generation/operation identities and receipts. A historical
    // revision is republished through a new generation, not a retained root.
    // Commit reference retirement first; an interruption afterward leaves
    // only unrecorded, unreachable files for the next maintenance run.
    conn.transaction(async |_, tx| {
        tx.query(
            "UPDATE publication_generations SET root_id=NULL
            WHERE root_id IS NOT NULL
              AND id IS DISTINCT FROM (SELECT active_generation FROM publication_state)
              AND id NOT IN (SELECT generation FROM publication_operations WHERE state='prepared')",
        )
        .statement()
        .await?;
        tx.query(
            "WITH RECURSIVE live(id) AS (
            SELECT root_id FROM publication_generations WHERE root_id IS NOT NULL
            UNION SELECT e.child FROM publication_edges e JOIN live l ON l.id=e.parent
        ) DELETE FROM publication_edges WHERE parent NOT IN (SELECT id FROM live)",
        )
        .statement()
        .await?;
        tx.query(
            "DELETE FROM publication_nodes WHERE id NOT IN (
            SELECT root_id FROM publication_generations WHERE root_id IS NOT NULL
            UNION SELECT child FROM publication_edges)",
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;
    let retained_nodes = retained.len();
    let removed_nodes = task::spawn_blocking(move || -> Result<usize> {
        // Keep the exclusive reader lease alive through the last disk effect.
        let _readers = readers;
        let _mutation = _mutation;
        let mut removed = 0;
        for id in nodes {
            if !retained.contains_key(&id) {
                tree.remove_node(id)?;
                removed += 1;
            }
        }
        Ok(removed)
    })
    .await??;
    Ok(Reclaimed {
        retained_nodes,
        removed_nodes,
    })
}
