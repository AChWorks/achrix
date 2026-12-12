// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r"
        CREATE TABLE editorial_edit_locks (
            id uuid PRIMARY KEY,
            content_id uuid NOT NULL REFERENCES editorial_content(id),
            actor_key text NOT NULL,
            acquired_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            released_at timestamptz,
            released_by text,
            CHECK ((released_at IS NULL) = (released_by IS NULL))
        );
    ").statement().await?;
    tx.query(r"
        CREATE UNIQUE INDEX editorial_one_edit_lock
            ON editorial_edit_locks(content_id) WHERE released_at IS NULL;
    ").statement().await?;
    Ok(())
}
