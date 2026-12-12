// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // These are independently site-owned identities. Neither their revisions
    // nor their receipts live in Control.
    tx.query(r"
        CREATE TABLE editorial_content (
            id uuid PRIMARY KEY,
            kind text NOT NULL CHECK (kind IN ('post','page')),
            head_revision uuid NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp()
        );
    ").statement().await?;
    tx.query(r"
        CREATE TABLE editorial_revisions (
            id uuid PRIMARY KEY,
            content_id uuid NOT NULL REFERENCES editorial_content(id),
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
            UNIQUE (content_id,id),
            FOREIGN KEY (content_id,parent_revision) REFERENCES editorial_revisions(content_id,id)
        );
    ").statement().await?;
    tx.query(r"
        ALTER TABLE editorial_content ADD CONSTRAINT editorial_head_owner
            FOREIGN KEY (id,head_revision) REFERENCES editorial_revisions(content_id,id)
            DEFERRABLE INITIALLY DEFERRED
    ").statement().await?;
    tx.query("CREATE INDEX editorial_list_order ON editorial_content (kind,created_at DESC,id DESC)").statement().await?;
    tx.query("CREATE INDEX editorial_history_order ON editorial_revisions (content_id,created_at DESC,id DESC)").statement().await?;
    tx.query(r"
        CREATE TABLE editorial_receipts (
            actor_key text NOT NULL,
            operation_id uuid NOT NULL,
            request_digest text NOT NULL,
            content_id uuid NOT NULL,
            revision_id uuid NOT NULL,
            PRIMARY KEY (actor_key,operation_id),
            FOREIGN KEY (content_id,revision_id) REFERENCES editorial_revisions(content_id,id)
        )
    ").statement().await?;

    tx.query(r"
        CREATE TABLE media_assets (
            id uuid PRIMARY KEY,
            head_revision uuid NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp()
        )
    ").statement().await?;
    tx.query("CREATE INDEX media_asset_order ON media_assets(created_at DESC,id DESC)").statement().await?;
    tx.query(r"
        CREATE TABLE media_sources (
            id uuid PRIMARY KEY,
            media_id uuid NOT NULL REFERENCES media_assets(id),
            parent_revision uuid,
            filename text NOT NULL,
            format text NOT NULL,
            byte_count bigint NOT NULL CHECK(byte_count >= 0),
            digest text NOT NULL,
            processing_error text,
            actor_key text NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            UNIQUE(media_id,id),
            FOREIGN KEY(media_id,parent_revision) REFERENCES media_sources(media_id,id)
        )
    ").statement().await?;
    tx.query(r"
        ALTER TABLE media_assets ADD CONSTRAINT media_head_owner
            FOREIGN KEY (id,head_revision) REFERENCES media_sources(media_id,id)
            DEFERRABLE INITIALLY DEFERRED
    ").statement().await?;
    tx.query(r"
        CREATE TABLE media_representations (
            source_id uuid NOT NULL REFERENCES media_sources(id),
            profile text NOT NULL,
            digest text NOT NULL,
            byte_count bigint NOT NULL CHECK(byte_count >= 0),
            width integer NOT NULL CHECK(width > 0),
            height integer NOT NULL CHECK(height > 0),
            PRIMARY KEY(source_id,profile)
        )
    ").statement().await?;
    tx.query(r"
        CREATE TABLE editorial_revision_media (
            revision_id uuid NOT NULL REFERENCES editorial_revisions(id),
            media_id uuid NOT NULL,
            source_id uuid NOT NULL,
            PRIMARY KEY(revision_id,media_id,source_id),
            FOREIGN KEY(media_id,source_id) REFERENCES media_sources(media_id,id)
        )
    ").statement().await?;
    tx.query("CREATE INDEX editorial_media_dependents ON editorial_revision_media(media_id,source_id,revision_id)").statement().await?;
    Ok(())
}
