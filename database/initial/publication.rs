// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r"
        CREATE TABLE publication_nodes(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            PRIMARY KEY (site_id,id)
        );
    ").statement().await?;
    tx.query(r"
        CREATE TABLE publication_edges(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            parent uuid NOT NULL,
            segment text NOT NULL,
            child uuid NOT NULL,
            FOREIGN KEY (site_id,parent) REFERENCES publication_nodes(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (site_id,child) REFERENCES publication_nodes(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            PRIMARY KEY (site_id,parent,segment),
            CHECK(parent<>child)
        )
    ").statement().await?;
    tx.query("CREATE INDEX publication_node_references ON publication_edges(site_id,child)")
        .statement()
        .await?;
    tx.query(r"
        CREATE TABLE publication_generations(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            root_id uuid,
            intent_version bigint NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            activated_at timestamptz,
            retired_at timestamptz,
            settings_revision uuid,
            renderer_digest text NOT NULL,
            claim_identity text NOT NULL,
            theme_revision uuid,
            PRIMARY KEY (site_id,id),
            FOREIGN KEY (site_id,root_id) REFERENCES publication_nodes(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (site_id,settings_revision) REFERENCES public_settings_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (site_id,theme_revision) REFERENCES theme_revisions(site_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;
    tx.query(
        "CREATE INDEX publication_generation_roots ON publication_generations(site_id,root_id)",
    )
    .statement()
    .await?;
    tx.query(r"
        CREATE TABLE publication_state(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            intent_version bigint NOT NULL DEFAULT 0,
            active_generation uuid,
            PRIMARY KEY (site_id),
            FOREIGN KEY (site_id,active_generation) REFERENCES publication_generations(site_id,id) DEFERRABLE INITIALLY IMMEDIATE
        )
    ").statement().await?;
    tx.query(concat!(r"
        CREATE TABLE publication_content(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            content_id uuid NOT NULL,
            kind text NOT NULL CHECK(kind IN (",initial_kinds!(),r")),
            bucket text NOT NULL,
            intended_revision uuid,
            active_revision uuid,
            active_route text,
            listing jsonb,
            first_published_at timestamptz,
            first_published_on date,
            CHECK((first_published_at IS NULL)=(first_published_on IS NULL)),
            CHECK(active_revision IS NULL OR first_published_on IS NOT NULL),
            archive_page integer CHECK(archive_page > 0),
            dirty boolean GENERATED ALWAYS AS (intended_revision IS DISTINCT FROM active_revision) STORED,
            PRIMARY KEY (site_id,content_id),
            FOREIGN KEY (site_id,content_id) REFERENCES editorial_content(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (site_id,content_id,intended_revision) REFERENCES editorial_revisions(site_id,content_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (site_id,content_id,active_revision) REFERENCES editorial_revisions(site_id,content_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            CHECK((active_revision IS NULL)=(active_route IS NULL))
        )
    ")).statement().await?;
    tx.query(
        "CREATE INDEX publication_dirty ON publication_content(site_id,content_id) WHERE dirty",
    )
    .statement()
    .await?;
    tx.query("CREATE INDEX publication_latest_posts ON publication_content(site_id,first_published_at DESC,content_id DESC) WHERE active_revision IS NOT NULL AND kind='post'").statement().await?;
    tx.query("CREATE INDEX publication_sitemap_bucket ON publication_content(site_id,bucket,content_id) WHERE active_revision IS NOT NULL").statement().await?;
    tx.query("CREATE INDEX publication_archive_month ON publication_content(site_id,date_trunc('month',first_published_on::timestamp),first_published_at DESC,content_id DESC) WHERE active_revision IS NOT NULL AND kind='post'").statement().await?;
    tx.query("CREATE INDEX publication_archive_page ON publication_content(site_id,date_trunc('month',first_published_on::timestamp),archive_page,first_published_at DESC,content_id DESC) WHERE active_revision IS NOT NULL AND kind='post'").statement().await?;
    tx.query("CREATE INDEX publication_active_revision ON publication_content(site_id,active_revision) WHERE active_revision IS NOT NULL").statement().await?;
    tx.query(r"
        CREATE TABLE publication_routes(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            route text NOT NULL,
            owner_key text NOT NULL,
            status text NOT NULL CHECK(status IN ('active','redirect','gone')),
            target text,
            PRIMARY KEY (site_id,route),
            CHECK((status='redirect')=(target IS NOT NULL))
        )
    ").statement().await?;
    tx.query("CREATE INDEX publication_route_owner ON publication_routes(site_id,owner_key,route)")
        .statement()
        .await?;
    tx.query(r"
        CREATE TABLE publication_collections(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            kind text NOT NULL CHECK(kind IN ('sitemap','archive','taxonomy')),
            bucket text NOT NULL,
            pages integer NOT NULL CHECK(pages>0),
            PRIMARY KEY (site_id,kind,bucket)
        )
    ").statement().await?;
    tx.query(r"
        CREATE TABLE publication_operations(
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            id uuid NOT NULL,
            actor_key text NOT NULL,
            expected_intent bigint NOT NULL,
            expected_generation uuid,
            generation uuid,
            state text NOT NULL CHECK(state IN ('prepared','confirmed','stale','not_started')),
            delta jsonb NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            PRIMARY KEY (site_id,id),
            FOREIGN KEY (site_id,expected_generation) REFERENCES publication_generations(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (site_id,generation) REFERENCES publication_generations(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            CHECK ((generation IS NULL) = (state='not_started'))
        )
    ").statement().await?;
    tx.query("CREATE UNIQUE INDEX publication_one_prepared ON publication_operations(site_id) WHERE state='prepared'").statement().await?;
    Ok(())
}
