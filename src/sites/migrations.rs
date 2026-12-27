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

/// A physical database has either not initialized or committed its entire
/// current schema. No earlier development schema is an admissible prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Progress {
    schema: SchemaKind,
    initialized: bool,
}

impl Progress {
    pub(crate) fn empty(schema: SchemaKind) -> Self {
        Self {
            schema,
            initialized: false,
        }
    }

    pub(crate) fn pending(&self) -> &'static [&'static str] {
        if self.initialized {
            &[]
        } else {
            names(self.schema)
        }
    }

    pub(crate) fn ready(&self) -> bool {
        self.initialized
    }
}

/// Native transactional initialization records its history with the schema.
/// The empty pre-transaction history is admitted only by the owning
/// first-use baseline check. Any owned database must match the current
/// history, never be interpreted as an older schema awaiting conversion.
pub(crate) async fn progress(connection: &Connection, schema: SchemaKind) -> Result<Progress> {
    if !connection.schema().has_table("migrations").await? {
        return Err(incompatible(connection));
    }
    require_current(connection, schema).await?;
    Ok(Progress {
        schema,
        initialized: true,
    })
}

pub(crate) fn incompatible(connection: &Connection) -> Error {
    Error::msg(format!(
        "{}: incompatible migration history: expected the complete current schema; inspect retained data with its matching build",
        connection.name()
    ))
}

/// Observe the exact history on the admitted native runtime backend.
pub(crate) async fn require_current(connection: &Connection, schema: SchemaKind) -> Result<()> {
    require_current_query(
        connection,
        schema,
        "SELECT migration, batch FROM public.migrations ORDER BY batch, migration",
        "Cannot read native migration history",
    )
    .await
}

// This zero-row query is also used by lifecycle inspection. Its selected
// columns deliberately cover the Control catalog and placement history.
macro_rules! control_catalog_shape {
    () => {
        "SELECT s.id, s.public_origin, s.public_base_path, s.management_origin, s.management_base_path, s.enabled, s.preview_origin, s.data_pool_id, s.data_epoch, p.instance_id, p.placement, m.operation_id, m.site_id, m.source_pool_id, m.source_instance_id, m.source_epoch, m.target_pool_id, m.target_instance_id, m.target_epoch, m.source_media_pool_id, m.source_media_instance_id, m.source_media_epoch, m.target_media_pool_id, m.target_media_instance_id, m.target_media_epoch, m.review_digest, m.committed FROM public.sites s JOIN public.site_data_pools p ON p.id=s.data_pool_id CROSS JOIN public.site_placement_moves m WHERE false"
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
            ") AS catalog_shape ON true ORDER BY batch, migration"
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
    let rows = connection
        .query(sql)
        .select()
        .await
        .map_err(|error| error.context(context))?;
    let names = names(schema);
    if rows.len() != names.len() {
        return Err(incompatible(connection));
    }
    for (row, name) in rows.into_iter().zip(names) {
        if row.try_get::<String>("migration")? != *name || row.try_get::<i32>("batch")? != 1 {
            return Err(incompatible(connection));
        }
    }
    Ok(())
}
