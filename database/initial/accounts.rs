// SPDX-License-Identifier: MPL-2.0
use crate::config::topology::SchemaKind;
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(
        r#"CREATE TABLE credentials (
        id uuid NOT NULL,
        login text COLLATE "C" NOT NULL CHECK (login <> ''),
        password_hash text NOT NULL,
        hash_revision bigint NOT NULL DEFAULT 1,
        enabled boolean NOT NULL DEFAULT true,
        epoch bigint NOT NULL DEFAULT 1
    )"#,
    )
    .statement()
    .await?;
    let schema = laravel::config()
        .section::<crate::app::MigrationTarget>()
        .target
        .schema();
    if schema == SchemaKind::Control {
        tx.query("ALTER TABLE credentials ADD PRIMARY KEY (id), ADD UNIQUE (login)")
            .statement()
            .await?;
    } else {
        tx.query("ALTER TABLE credentials ADD COLUMN site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id), ADD PRIMARY KEY (site_id,id), ADD UNIQUE (site_id,login)").statement().await?;
    }
    tx.query(
        r"CREATE TABLE accounts (
        id bigint NOT NULL,
        creation_id uuid NOT NULL,
        local_credential_id uuid,
        shared_installation_id uuid,
        shared_credential_id uuid,
        enabled boolean NOT NULL DEFAULT true,
        epoch bigint NOT NULL DEFAULT 1,
        administrator boolean NOT NULL DEFAULT false,
        content_read boolean NOT NULL DEFAULT false,
        draft_edit boolean NOT NULL DEFAULT false,
        theme_author boolean NOT NULL DEFAULT false,
        media_select boolean NOT NULL DEFAULT false,
        CHECK ((shared_installation_id IS NULL) = (shared_credential_id IS NULL)),
        CHECK (local_credential_id IS NULL OR shared_credential_id IS NULL)
    )",
    )
    .statement()
    .await?;
    if schema == SchemaKind::Control {
        tx.query("ALTER TABLE accounts ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY, ADD PRIMARY KEY (id), ADD UNIQUE (creation_id), ADD UNIQUE (local_credential_id), ADD FOREIGN KEY (local_credential_id) REFERENCES credentials(id), ADD UNIQUE (shared_installation_id,shared_credential_id), ADD CONSTRAINT control_local_credentials CHECK (shared_credential_id IS NULL)").statement().await?;
    } else {
        // Account references remain stable within the logical site. A pool
        // sequence is not portable site state and must never be rewound by
        // restoration of a single tenant.
        tx.query("CREATE TABLE account_identity (site_id uuid PRIMARY KEY DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id), last_id bigint NOT NULL DEFAULT 0 CHECK (last_id >= 0))").statement().await?;
        tx.query(laravel::db::AssertSqlSafe(format!("CREATE FUNCTION public.achrix_next_account_id() RETURNS bigint LANGUAGE sql VOLATILE SECURITY INVOKER SET search_path = pg_catalog AS $alloc${}$alloc$", crate::sites::runtime::NEXT_ACCOUNT_ID_BODY))).statement().await?;
        tx.query("ALTER TABLE accounts ALTER COLUMN id SET DEFAULT public.achrix_next_account_id(), ADD COLUMN site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id), ADD PRIMARY KEY (site_id,id), ADD UNIQUE (site_id,creation_id), ADD UNIQUE (site_id,local_credential_id), ADD FOREIGN KEY (site_id,local_credential_id) REFERENCES credentials(site_id,id) DEFERRABLE INITIALLY IMMEDIATE, ADD UNIQUE (site_id,shared_installation_id,shared_credential_id)").statement().await?;
        tx.query(r"CREATE TABLE account_shared_link_history (
            site_id uuid NOT NULL DEFAULT public.achrix_current_site() REFERENCES public.site_enrollments(site_id),
            account_id bigint NOT NULL,
            account_epoch bigint NOT NULL,
            installation_id uuid NOT NULL,
            credential_id uuid NOT NULL,
            reason text NOT NULL,
            transfer_review text,
            retired_at timestamptz NOT NULL DEFAULT statement_timestamp(),
            FOREIGN KEY (site_id,account_id) REFERENCES accounts(site_id,id) DEFERRABLE INITIALLY IMMEDIATE,
            PRIMARY KEY (site_id,account_id, account_epoch)
        )").statement().await?;
        tx.query("CREATE INDEX shared_link_transfer_review ON account_shared_link_history(site_id,transfer_review) WHERE transfer_review IS NOT NULL").statement().await?;
    }
    Ok(())
}
