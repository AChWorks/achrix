// SPDX-License-Identifier: MPL-2.0
use crate::config::topology::Scope;
use laravel::{
    Error, Result,
    db::{Connection, Migrations},
};

include!(concat!(env!("OUT_DIR"), "/migration_sets.rs"));

pub fn composition(scope: Scope) -> Migrations {
    let mut migrations = common();
    if scope == Scope::Control {
        migrations.add(control());
    } else {
        migrations.add(site());
    }
    migrations
}

pub(crate) fn expected(scope: Scope) -> Vec<&'static str> {
    let mut names = COMMON.to_vec();
    if scope == Scope::Control {
        names.extend_from_slice(CONTROL);
    } else {
        names.extend_from_slice(SITE);
    }
    names.sort_unstable();
    names
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Progress {
    expected: Vec<&'static str>,
    applied: usize,
}

impl Progress {
    pub(crate) fn empty(scope: Scope) -> Self {
        Self {
            expected: expected(scope),
            applied: 0,
        }
    }
    pub(crate) fn pending(&self) -> &[&'static str] {
        &self.expected[self.applied..]
    }
    pub(crate) fn has(&self, migration: &str) -> bool {
        self.expected[..self.applied].contains(&migration)
    }
    pub(crate) fn ready(&self) -> bool {
        self.pending().is_empty()
    }
}

/// The native history is the only record of completed migrations.
/// Forward-only startup recognizes only an ordered, unique prefix.
pub(crate) async fn progress(connection: &Connection, scope: Scope) -> Result<Progress> {
    let rows = if connection.schema().has_table("migrations").await? {
        connection
            .query("SELECT migration, batch FROM public.migrations ORDER BY batch, migration")
            .select()
            .await
            .map_err(|e| e.context("Cannot read native migration history"))?
    } else {
        Vec::new()
    };
    validate_progress(connection, scope, rows)
}

/// Runtime history is mandatory. Query it directly on the admitted native
/// backend, preserving the exact prefix/batch validator used by lifecycle.
pub(crate) async fn require_current(connection: &Connection, scope: Scope) -> Result<()> {
    let rows = connection
        .query("SELECT migration, batch FROM public.migrations ORDER BY batch, migration")
        .select()
        .await
        .map_err(|e| e.context("Cannot read native migration history"))?;
    if !validate_progress(connection, scope, rows)?.ready() {
        return Err(Error::msg("Runtime target has incomplete migration state"));
    }
    Ok(())
}

fn validate_progress(
    connection: &Connection,
    scope: Scope,
    rows: Vec<laravel::db::Row>,
) -> Result<Progress> {
    let expected = expected(scope);
    if rows.is_empty() {
        return Err(Error::msg(format!(
            "{}: incompatible migration history: ownership exists without its recorded migration",
            connection.name()
        )));
    }
    let mut previous_batch = 0;
    for (index, row) in rows.iter().enumerate() {
        let name: String = row.try_get("migration")?;
        let batch: i32 = row.try_get("batch")?;
        if expected.get(index).is_none_or(|expected| *expected != name)
            || batch < 1
            || batch < previous_batch
            || batch - previous_batch > 1
        {
            return Err(Error::msg(format!(
                "{}: incompatible migration history: not a valid forward prefix",
                connection.name()
            )));
        }
        previous_batch = batch;
    }
    Ok(Progress {
        applied: rows.len(),
        expected,
    })
}
