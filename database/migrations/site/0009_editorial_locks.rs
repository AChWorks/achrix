// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r"
        CREATE TABLE editorial_edit_locks (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            content_id uuid NOT NULL,
            actor_key text NOT NULL,
            acquired_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            released_at timestamptz,
            released_by text,
            PRIMARY KEY (site_id,id),
            FOREIGN KEY (site_id,content_id) REFERENCES editorial_content(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            CHECK ((released_at IS NULL) = (released_by IS NULL))
        );
    ").statement().await?;
    tx.query(r"
        CREATE UNIQUE INDEX editorial_one_edit_lock
            ON editorial_edit_locks(site_id,content_id) WHERE released_at IS NULL;
    ").statement().await?;
    Ok(())
}
