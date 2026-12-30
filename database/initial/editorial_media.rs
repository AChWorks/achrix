// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // These are independently site-owned identities. Neither their revisions
    // nor their receipts live in Control.
    tx.query(concat!(r"
        CREATE TABLE editorial_content (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            trashed boolean NOT NULL DEFAULT false,
            kind text NOT NULL CHECK (kind IN (",initial_kinds!(),r")),
            head_revision uuid NOT NULL,
            search_key text NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY (site_id,id)
        );
    ")).statement().await?;
    tx.query(r"
        CREATE TABLE editorial_recovery_starts (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            actor_key text NOT NULL,
            id uuid NOT NULL,
            PRIMARY KEY(site_id,actor_key,id)
        )
    ").statement().await?;
    tx.query(r"
        CREATE TABLE editorial_recoveries (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            actor_key text NOT NULL,
            id uuid NOT NULL,
            previous_id uuid,
            content_id uuid NOT NULL,
            kind text NOT NULL,
            base_revision uuid,
            snapshot jsonb NOT NULL,
            saved_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY(site_id,actor_key,id)
        )
    ").statement().await?;
    tx.query("CREATE INDEX recovery_order ON editorial_recoveries(site_id,actor_key,kind,saved_at DESC,id DESC)").statement().await?;
    tx.query(r"
        CREATE TABLE editorial_revisions (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            content_id uuid NOT NULL,
            parent_revision uuid,
            schema_version integer NOT NULL CHECK (schema_version > 0),
            title text NOT NULL,
            description text NOT NULL,
            route text NOT NULL,
            language text NOT NULL,
            direction text NOT NULL CHECK (direction IN ('ltr','rtl','auto')),
            document jsonb NOT NULL,
            actor_key text NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY (site_id,id),
            FOREIGN KEY (site_id,content_id) REFERENCES editorial_content(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            UNIQUE (site_id,content_id,id),
            FOREIGN KEY (site_id,content_id,parent_revision) REFERENCES editorial_revisions(site_id,content_id,id) DEFERRABLE INITIALLY IMMEDIATE
        );
    ").statement().await?;
    tx.query(r"
        ALTER TABLE editorial_content ADD CONSTRAINT editorial_head_owner
            FOREIGN KEY (site_id,id,head_revision) REFERENCES editorial_revisions(site_id,content_id,id)
            DEFERRABLE INITIALLY DEFERRED
    ").statement().await?;
    tx.query("CREATE INDEX editorial_list_order ON editorial_content (site_id,kind,trashed,created_at DESC,id DESC)").statement().await?;
    tx.query("CREATE INDEX editorial_history_order ON editorial_revisions (site_id,content_id,created_at DESC,id DESC)").statement().await?;
    tx.query(r"
        CREATE TABLE editorial_blocks (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            block_id uuid NOT NULL,
            revision_id uuid NOT NULL,
            parent_id uuid,
            label text NOT NULL,
            source_id uuid NOT NULL,
            source_index integer NOT NULL,
            snapshot jsonb NOT NULL,
            actor_key text NOT NULL,
            PRIMARY KEY(site_id,block_id,revision_id),
            UNIQUE NULLS NOT DISTINCT(site_id,block_id,parent_id),
            FOREIGN KEY(site_id,block_id,parent_id) REFERENCES editorial_blocks(site_id,block_id,revision_id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY(site_id,source_id) REFERENCES editorial_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;
    tx.query(r"
        CREATE TABLE editorial_receipts (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            actor_key text NOT NULL,
            operation_id uuid NOT NULL,
            request_digest text NOT NULL,
            action text NOT NULL,
            source_content_id uuid,
            source_revision_id uuid,
            FOREIGN KEY (site_id,source_content_id,source_revision_id) REFERENCES editorial_revisions(site_id,content_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            content_id uuid NOT NULL,
            revision_id uuid NOT NULL,
            PRIMARY KEY (site_id,actor_key,operation_id),
            FOREIGN KEY (site_id,content_id,revision_id) REFERENCES editorial_revisions(site_id,content_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;

    tx.query(r"
        CREATE TABLE media_assets (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            head_revision uuid NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY (site_id,id)
        )
    ").statement().await?;
    tx.query("CREATE INDEX media_asset_order ON media_assets(site_id,created_at DESC,id DESC)")
        .statement()
        .await?;
    tx.query(r"
        CREATE TABLE media_sources (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            media_id uuid NOT NULL,
            parent_revision uuid,
            filename text NOT NULL,
            format text NOT NULL,
            byte_count bigint NOT NULL CHECK(byte_count >= 0),
            digest text NOT NULL,
            processing_error text,
            optimization_request uuid,
            optimization_failed boolean NOT NULL DEFAULT false,
            optimized_for jsonb,
            actor_key text NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY (site_id,id),
            FOREIGN KEY (site_id,media_id) REFERENCES media_assets(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            UNIQUE (site_id,media_id,id),
            FOREIGN KEY (site_id,media_id,parent_revision) REFERENCES media_sources(site_id,media_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;
    tx.query(
        r"
        ALTER TABLE media_assets ADD CONSTRAINT media_head_owner
            FOREIGN KEY (site_id,id,head_revision) REFERENCES media_sources(site_id,media_id,id)
            DEFERRABLE INITIALLY DEFERRED
    ",
    )
    .statement()
    .await?;
    tx.query(r"
        CREATE TABLE media_representations (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            source_id uuid NOT NULL,
            profile text NOT NULL,
            format text NOT NULL,
            digest text NOT NULL,
            byte_count bigint NOT NULL CHECK(byte_count >= 0),
            width integer NOT NULL CHECK(width > 0),
            height integer NOT NULL CHECK(height > 0),
            FOREIGN KEY (site_id,source_id) REFERENCES media_sources(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            PRIMARY KEY (site_id,source_id,profile)
        )
    ").statement().await?;
    tx.query(r"
        CREATE TABLE editorial_revision_media (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            revision_id uuid NOT NULL,
            media_id uuid NOT NULL,
            source_id uuid NOT NULL,
            FOREIGN KEY (site_id,revision_id) REFERENCES editorial_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            PRIMARY KEY (site_id,revision_id,media_id,source_id),
            FOREIGN KEY (site_id,media_id,source_id) REFERENCES media_sources(site_id,media_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;
    tx.query("CREATE INDEX editorial_media_dependents ON editorial_revision_media(site_id,media_id,source_id,revision_id)").statement().await?;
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
    tx.query(
        r"
        CREATE UNIQUE INDEX editorial_one_edit_lock
            ON editorial_edit_locks(site_id,content_id) WHERE released_at IS NULL;
    ",
    )
    .statement()
    .await?;
    tx.query(
        "CREATE INDEX media_original_bytes ON media_sources(site_id,format,digest,byte_count)",
    )
    .statement()
    .await?;
    tx.query(r"
        CREATE TABLE media_settings (
            site_id uuid PRIMARY KEY DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            revision uuid NOT NULL,
            profile jsonb NOT NULL
        )
    ").statement().await?;
    tx.query("CREATE INDEX media_pending ON media_sources(site_id,created_at,id) WHERE optimization_request IS NOT NULL").statement().await?;
    tx.query("CREATE INDEX media_clean_bytes ON media_representations(site_id,profile,digest,byte_count)").statement().await?;
    tx.query("CREATE INDEX media_source_history ON media_sources(site_id,media_id,created_at DESC,id DESC)").statement().await?;
    Ok(())
}
