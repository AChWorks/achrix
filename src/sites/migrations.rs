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

fn incompatible(connection: &Connection) -> Error {
    Error::msg(format!(
        "{}: incompatible migration history: expected the complete current schema; inspect retained data with its matching build",
        connection.name()
    ))
}

/// Observe the exact history on the admitted native runtime backend.
pub(crate) async fn require_current(connection: &Connection, schema: SchemaKind) -> Result<()> {
    let rows = connection
        .query("SELECT migration, batch FROM public.migrations ORDER BY batch, migration")
        .select()
        .await
        .map_err(|error| error.context("Cannot read native migration history"))?;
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
