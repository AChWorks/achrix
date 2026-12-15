// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx:&mut Transaction<'_>)->laravel::Result<()> {
    for statement in r"
        CREATE TABLE theme_assets(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            digest text NOT NULL,
            kind text NOT NULL,
            byte_count bigint NOT NULL CHECK(byte_count>=0),
            PRIMARY KEY (site_id,digest,kind)
        );
        CREATE TABLE themes(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            head_revision uuid,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY (site_id,id)
        );
        CREATE TABLE theme_revisions(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            theme_id uuid NOT NULL,
            parent_revision uuid,
            actor_key text NOT NULL,
            source text NOT NULL,
            name text GENERATED ALWAYS AS ((source::jsonb->>'name')) STORED,
            digest text NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY (site_id,id),
            FOREIGN KEY (site_id,theme_id) REFERENCES themes(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            UNIQUE (site_id,theme_id,id),
            FOREIGN KEY (site_id,theme_id,parent_revision) REFERENCES theme_revisions(site_id,theme_id,id) DEFERRABLE INITIALLY IMMEDIATE
        );
        ALTER TABLE themes ADD FOREIGN KEY (site_id,id,head_revision) REFERENCES theme_revisions(site_id,theme_id,id) DEFERRABLE INITIALLY IMMEDIATE;
        CREATE INDEX theme_revision_history ON theme_revisions(site_id,theme_id,created_at DESC,id DESC);
        CREATE TABLE theme_state(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            intended_revision uuid,
            PRIMARY KEY (site_id),
            FOREIGN KEY (site_id,intended_revision) REFERENCES theme_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE
        );
        ALTER TABLE publication_generations ADD COLUMN theme_revision uuid, ADD FOREIGN KEY (site_id,theme_revision) REFERENCES theme_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE;
    ".split(';').map(str::trim).filter(|s|!s.is_empty()) {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
