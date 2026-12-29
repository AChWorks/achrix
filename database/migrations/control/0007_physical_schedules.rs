// SPDX-License-Identifier: MPL-2.0
//! One indexed due queue for the installation. Only references to content
//! are stored here. Restoring a site never copies a pending authorization.
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for sql in [
        "ALTER TABLE sites ADD COLUMN publication_zone text NOT NULL DEFAULT 'UTC'",
        "CREATE TABLE scheduled_posts(
            id uuid PRIMARY KEY, site_id uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
            content_id uuid NOT NULL, revision_id uuid NOT NULL, scheduled_at timestamptz NOT NULL,
            local_time text NOT NULL, time_zone text NOT NULL, authority jsonb NOT NULL, attempt_id uuid NOT NULL,
            data_epoch bigint NOT NULL, publication_baseline text NOT NULL,
            state text NOT NULL CHECK(state IN ('scheduled','attention','processing','cancelled','confirmed')),
            next_check timestamptz, conditions jsonb, error text, public_url text,
            CHECK ((state IN ('scheduled','processing'))=(next_check IS NOT NULL))
        )",
        "CREATE UNIQUE INDEX schedule_current ON scheduled_posts(site_id,content_id)
            WHERE state IN ('scheduled','attention','processing')",
        "CREATE INDEX schedule_due ON scheduled_posts(next_check,id) WHERE next_check IS NOT NULL",
        "CREATE INDEX schedule_list ON scheduled_posts(site_id,scheduled_at,id)
            WHERE state IN ('scheduled','attention','processing')",
        "CREATE TABLE schedule_receipts(
            site_id uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE, actor_key text NOT NULL,
            operation_id uuid NOT NULL, request_digest text NOT NULL, result jsonb NOT NULL,
            PRIMARY KEY(site_id,actor_key,operation_id)
        )"
    ] { tx.query(sql).statement().await?; }
    Ok(())
}
