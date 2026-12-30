// SPDX-License-Identifier: MPL-2.0
use crate::config::topology::SchemaKind;
use laravel::{
    Error, Result,
    db::{Connection, Migrations},
};

#[path = "../../database/initial/mod.rs"]
pub(crate) mod initial;

include!(concat!(env!("OUT_DIR"), "/migration_sets.rs"));

pub(crate) fn composition(schema: SchemaKind) -> Migrations {
    match schema {
        SchemaKind::Control => control(),
        SchemaKind::Site => site(),
    }
}

fn names(schema: SchemaKind) -> &'static [&'static str] {
    match schema {
        SchemaKind::Control => CONTROL,
        SchemaKind::Site => SITE,
    }
}

pub(crate) fn expected(schema: SchemaKind) -> Vec<&'static str> {
    names(schema).to_vec()
}

/// Every admitted suffix preserves the first step's ownership and portable
/// projection. An initialized prefix still owns its sites while offline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Progress {
    schema: SchemaKind,
    applied: usize,
}
impl Progress {
    pub(crate) fn empty(schema: SchemaKind) -> Self {
        Self { schema, applied: 0 }
    }
    pub(crate) fn initialized(&self) -> bool {
        self.applied != 0
    }
    pub(crate) fn pending(&self) -> &'static [&'static str] {
        &names(self.schema)[self.applied..]
    }
    pub(crate) fn ready(&self) -> bool {
        self.pending().is_empty()
    }
}

pub(crate) fn compatible_site_capture(history: &[String]) -> bool {
    !history.is_empty()
        && history.len() <= SITE.len()
        && history.iter().zip(SITE).all(|(a, b)| a == *b)
}

const HISTORY: &str = "SELECT migration, batch FROM public.migrations ORDER BY id";

pub(crate) async fn progress(connection: &Connection, schema: SchemaKind) -> Result<Progress> {
    if !connection.schema().has_table("migrations").await? {
        return Err(incompatible(connection));
    }
    read_history(
        connection,
        schema,
        HISTORY,
        "Cannot read native migration history",
    )
    .await
}

pub(crate) fn incompatible(connection: &Connection) -> Error {
    Error::msg(format!(
        "{}: incompatible migration history: expected the supported schema sequence; inspect retained data with its matching build",
        connection.name()
    ))
}

/// Observe the exact history on the admitted native runtime backend.
pub(crate) async fn require_current(connection: &Connection, schema: SchemaKind) -> Result<()> {
    require_current_query(
        connection,
        schema,
        HISTORY,
        "Cannot read native migration history",
    )
    .await
}

// This zero-row query is also used by lifecycle inspection. Its selected
// columns deliberately cover the Control catalog and placement history.
macro_rules! control_catalog_shape {
    () => {
        "SELECT s.id, s.public_origin, s.public_base_path, s.management_origin, s.management_base_path, s.enabled, s.availability_revision, s.availability_pending, s.availability_receipt, s.paused_root, s.preview_origin, s.data_pool_id, s.data_epoch, p.instance_id, p.placement, m.operation_id, m.site_id, m.source_pool_id, m.source_instance_id, m.source_epoch, m.target_pool_id, m.target_instance_id, m.target_epoch, m.source_media_pool_id, m.source_media_instance_id, m.source_media_epoch, m.target_media_pool_id, m.target_media_instance_id, m.target_media_epoch, m.review_digest, m.committed FROM public.sites s JOIN public.site_data_pools p ON p.id=s.data_pool_id CROSS JOIN public.site_placement_moves m WHERE false"
    };
}

pub(crate) async fn inspect_control_catalog(connection: &Connection) -> Result<()> {
    connection
        .query(control_catalog_shape!())
        .select()
        .await
        .map_err(|e| e.context("Incompatible Control catalog or placement history"))?;
    Ok(())
}

pub(crate) async fn require_current_control_catalog(connection: &Connection) -> Result<()> {
    // Referencing the zero-row probe also retains its relation and column
    // permission checks. History and shape share one runtime observation.
    require_current_query(
        connection,
        SchemaKind::Control,
        concat!(
            "SELECT migration, batch FROM public.migrations LEFT JOIN (",
            control_catalog_shape!(),
            ") AS catalog_shape ON true ORDER BY public.migrations.id"
        ),
        "Incompatible Control catalog or placement history; cannot read native migration history",
    )
    .await
}

async fn require_current_query(
    connection: &Connection,
    schema: SchemaKind,
    sql: &'static str,
    context: &'static str,
) -> Result<()> {
    if !read_history(connection, schema, sql, context)
        .await?
        .ready()
    {
        return Err(incompatible(connection));
    }
    Ok(())
}

fn valid_step(expected: &[&str], applied: usize, previous: i32, name: &str, batch: i32) -> bool {
    expected.get(applied) == Some(&name)
        && batch > 0
        && (batch == previous || previous.checked_add(1) == Some(batch))
}

async fn read_history(
    connection: &Connection,
    schema: SchemaKind,
    sql: &'static str,
    context: &'static str,
) -> Result<Progress> {
    let rows = connection
        .query(sql)
        .select()
        .await
        .map_err(|error| error.context(context))?;
    let mut progress = Progress::empty(schema);
    let mut previous = 0;
    for row in rows {
        let batch = row.try_get::<i32>("batch")?;
        let name = row.try_get::<String>("migration")?;
        if !valid_step(names(schema), progress.applied, previous, &name, batch) {
            return Err(incompatible(connection));
        }
        progress.applied += 1;
        previous = batch;
    }
    if !progress.initialized() {
        return Err(incompatible(connection));
    }
    Ok(progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_ordered_native_batches_are_admissible() {
        let names = ["a", "b", "c"];
        for (n, prev, name, batch, valid) in [
            (0, 0, "a", 1, true),
            (0, 0, "a", 0, false),
            (0, 0, "a", 2, false),
            (1, 1, "b", 1, true),
            (1, 1, "b", 2, true),
            (1, 1, "b", 3, false),
            (1, 1, "a", 1, false),
            (1, 1, "c", 1, false),
            (2, 2, "c", 1, false),
            (3, 1, "d", 1, false),
            (0, 0, "old", 1, false),
        ] {
            assert_eq!(valid_step(&names, n, prev, name, batch), valid);
        }
        assert!(!compatible_site_capture(&[]));
        assert!(!compatible_site_capture(&["0001_other".to_string()]));
        assert!(compatible_site_capture(&[SITE[0].to_string()]));
    }
}
