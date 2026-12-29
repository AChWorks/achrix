// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r"
        CREATE TABLE taxonomy_terms (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            kind text NOT NULL CHECK(kind IN ('category','tag')),
            head_revision uuid NOT NULL,
            active_revision uuid,
            PRIMARY KEY(site_id,id)
        )
    ").statement().await?;
    tx.query(r"
        CREATE TABLE taxonomy_revisions (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            term_id uuid NOT NULL,
            parent_id uuid,
            name text NOT NULL,
            slug text NOT NULL,
            description text NOT NULL,
            aliases jsonb NOT NULL CHECK(jsonb_typeof(aliases)='array'),
            search_key text NOT NULL,
            seo_title text NOT NULL,
            seo_description text NOT NULL,
            noindex boolean NOT NULL,
            image_id uuid,
            image_revision uuid,
            retired boolean NOT NULL,
            replacement_id uuid,
            actor_key text NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY(site_id,id),
            UNIQUE(site_id,term_id,id),
            CHECK (parent_id<>term_id AND replacement_id<>term_id),
            CHECK (replacement_id IS NULL OR retired),
            CHECK ((image_id IS NULL)=(image_revision IS NULL)),
            FOREIGN KEY(site_id,term_id) REFERENCES taxonomy_terms(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY(site_id,parent_id) REFERENCES taxonomy_terms(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY(site_id,replacement_id) REFERENCES taxonomy_terms(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY(site_id,image_id,image_revision) REFERENCES media_sources(site_id,media_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;
    tx.query(r"
        ALTER TABLE taxonomy_terms
        ADD FOREIGN KEY(site_id,id,head_revision) REFERENCES taxonomy_revisions(site_id,term_id,id) DEFERRABLE INITIALLY DEFERRED,
        ADD FOREIGN KEY(site_id,id,active_revision) REFERENCES taxonomy_revisions(site_id,term_id,id) DEFERRABLE INITIALLY DEFERRED
    ").statement().await?;
    tx.query("CREATE INDEX taxonomy_children ON taxonomy_revisions(site_id,parent_id,term_id)")
        .statement()
        .await?;
    tx.query("CREATE INDEX taxonomy_replacements ON taxonomy_revisions(site_id,replacement_id,term_id) WHERE retired").statement().await?;
    tx.query("CREATE INDEX taxonomy_slugs ON taxonomy_revisions(site_id,hashtext(slug))")
        .statement()
        .await?;
    tx.query(r"
        CREATE TABLE taxonomy_receipts (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            actor_key text NOT NULL,
            operation_id uuid NOT NULL,
            request_digest text NOT NULL,
            response jsonb NOT NULL,
            PRIMARY KEY(site_id,actor_key,operation_id)
        )
    ").statement().await?;
    tx.query(laravel::db::AssertSqlSafe(format!(
        r"
        CREATE FUNCTION public.taxonomy_resolved(active boolean)
        RETURNS TABLE(term_id uuid,resolved_id uuid) LANGUAGE sql STABLE SECURITY INVOKER
        SET search_path=pg_catalog AS $resolve${}$resolve$
    ",
        crate::taxonomy::RESOLVED_BODY
    )))
    .statement()
    .await?;
    Ok(())
}
