// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx:&mut Transaction<'_>)->laravel::Result<()> {
    for statement in r"
        CREATE TABLE theme_assets(
            digest text NOT NULL,
            kind text NOT NULL,
            byte_count bigint NOT NULL CHECK(byte_count>=0),
            PRIMARY KEY(digest,kind)
        );
        CREATE TABLE themes(
            id uuid PRIMARY KEY,
            head_revision uuid,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp()
        );
        CREATE TABLE theme_revisions(
            id uuid PRIMARY KEY,
            theme_id uuid NOT NULL REFERENCES themes(id),
            parent_revision uuid,
            actor_key text NOT NULL,
            source text NOT NULL,
            name text GENERATED ALWAYS AS ((source::jsonb->>'name')) STORED,
            digest text NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            UNIQUE(theme_id,id),
            FOREIGN KEY(theme_id,parent_revision) REFERENCES theme_revisions(theme_id,id)
        );
        ALTER TABLE themes ADD FOREIGN KEY(id,head_revision) REFERENCES theme_revisions(theme_id,id);
        CREATE INDEX theme_revision_history ON theme_revisions(theme_id,created_at DESC,id DESC);
        CREATE TABLE theme_state(
            singleton boolean PRIMARY KEY CHECK(singleton),
            intended_revision uuid REFERENCES theme_revisions(id)
        );
        INSERT INTO theme_state(singleton) VALUES(true);
        ALTER TABLE publication_generations ADD COLUMN theme_revision uuid REFERENCES theme_revisions(id);
    ".split(';').map(str::trim).filter(|s|!s.is_empty()) {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
