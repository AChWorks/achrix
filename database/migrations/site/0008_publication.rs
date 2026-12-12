// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx:&mut Transaction<'_>)->laravel::Result<()>{
    tx.query(r"
        CREATE TABLE publication_nodes(id uuid PRIMARY KEY);
    ").statement().await?;
    tx.query(r"
        CREATE TABLE publication_edges(
            parent uuid NOT NULL REFERENCES publication_nodes(id),
            segment text NOT NULL,
            child uuid NOT NULL REFERENCES publication_nodes(id),
            PRIMARY KEY(parent,segment),
            CHECK(parent<>child)
        )
    ").statement().await?;
    tx.query("CREATE INDEX publication_node_references ON publication_edges(child)").statement().await?;
    tx.query(r"
        CREATE TABLE publication_generations(
            id uuid PRIMARY KEY,
            root_id uuid REFERENCES publication_nodes(id),
            intent_version bigint NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            activated_at timestamptz,
            retired_at timestamptz
        )
    ").statement().await?;
    tx.query("CREATE INDEX publication_generation_roots ON publication_generations(root_id)").statement().await?;
    tx.query(r"
        CREATE TABLE publication_state(
            singleton boolean PRIMARY KEY CHECK(singleton),
            intent_version bigint NOT NULL DEFAULT 0,
            active_generation uuid REFERENCES publication_generations(id)
        )
    ").statement().await?;
    tx.query("INSERT INTO publication_state(singleton) VALUES(true)").statement().await?;
    tx.query(r"
        CREATE TABLE publication_content(
            content_id uuid PRIMARY KEY REFERENCES editorial_content(id),
            kind text NOT NULL CHECK(kind IN ('post','page')),
            bucket text NOT NULL,
            intended_revision uuid,
            active_revision uuid,
            active_route text,
            first_published_at timestamptz,
            archive_month text,
            archive_page integer CHECK(archive_page > 0),
            dirty boolean GENERATED ALWAYS AS (intended_revision IS DISTINCT FROM active_revision) STORED,
            FOREIGN KEY(content_id,intended_revision) REFERENCES editorial_revisions(content_id,id),
            FOREIGN KEY(content_id,active_revision) REFERENCES editorial_revisions(content_id,id),
            CHECK((active_revision IS NULL)=(active_route IS NULL))
        )
    ").statement().await?;
    tx.query("CREATE INDEX publication_dirty ON publication_content(content_id) WHERE dirty").statement().await?;
    tx.query("CREATE INDEX publication_latest_posts ON publication_content(first_published_at DESC,content_id DESC) WHERE active_revision IS NOT NULL AND kind='post'").statement().await?;
    tx.query("CREATE INDEX publication_sitemap_bucket ON publication_content(bucket,content_id) WHERE active_revision IS NOT NULL").statement().await?;
    tx.query("CREATE INDEX publication_archive_month ON publication_content(archive_month,first_published_at DESC,content_id DESC) WHERE active_revision IS NOT NULL AND kind='post'").statement().await?;
    tx.query("CREATE INDEX publication_archive_page ON publication_content(archive_month,archive_page,first_published_at DESC,content_id DESC) WHERE active_revision IS NOT NULL AND kind='post'").statement().await?;
    tx.query("CREATE INDEX publication_active_revision ON publication_content(active_revision) WHERE active_revision IS NOT NULL").statement().await?;
    tx.query(r"
        CREATE TABLE publication_routes(
            route text PRIMARY KEY,
            owner_key text NOT NULL,
            status text NOT NULL CHECK(status IN ('active','redirect','gone')),
            target text,
            CHECK((status='redirect')=(target IS NOT NULL))
        )
    ").statement().await?;
    tx.query("CREATE INDEX publication_route_owner ON publication_routes(owner_key,route)").statement().await?;
    tx.query(r"
        CREATE TABLE publication_collections(
            kind text NOT NULL CHECK(kind IN ('sitemap','archive')),
            bucket text NOT NULL,
            pages integer NOT NULL CHECK(pages>0),
            PRIMARY KEY(kind,bucket)
        )
    ").statement().await?;
    tx.query(r"
        CREATE TABLE publication_operations(
            id uuid PRIMARY KEY,
            actor_key text NOT NULL,
            expected_intent bigint NOT NULL,
            expected_generation uuid REFERENCES publication_generations(id),
            generation uuid REFERENCES publication_generations(id),
            state text NOT NULL CHECK(state IN ('prepared','confirmed','stale','not_started')),
            delta jsonb NOT NULL,
            created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            CHECK ((generation IS NULL) = (state='not_started'))
        )
    ").statement().await?;
    tx.query("CREATE UNIQUE INDEX publication_one_prepared ON publication_operations((state)) WHERE state='prepared'").statement().await?;
    Ok(())
}
