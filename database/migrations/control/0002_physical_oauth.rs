// SPDX-License-Identifier: MPL-2.0
//! Installation-local trust. No codes, grants or tokens in portable site data.
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE oauth_sites (
        site_id uuid PRIMARY KEY REFERENCES sites(id) ON DELETE CASCADE,
        enabled boolean NOT NULL
    )").statement().await?;
    tx.query("CREATE TABLE oauth_clients (
        site_id uuid NOT NULL REFERENCES oauth_sites(site_id) ON DELETE CASCADE,
        client_id text NOT NULL,
        registration uuid UNIQUE NOT NULL DEFAULT gen_random_uuid(),
        redirect_uris jsonb NOT NULL,
        PRIMARY KEY(site_id,client_id)
    )").statement().await?;
    tx.query("CREATE TABLE oauth_connections (
        id uuid PRIMARY KEY,
        site_id uuid NOT NULL,
        client_id text NOT NULL,
        resource text NOT NULL,
        account_id bigint NOT NULL,
        identity_digest text NOT NULL,
        content_read boolean NOT NULL,
        draft_edit boolean NOT NULL,
        redirect_uri text NOT NULL,
        code_digest text NOT NULL UNIQUE,
        challenge text NOT NULL,
        token_digest text UNIQUE,
        expires_at timestamptz NOT NULL,
        CHECK (content_read OR draft_edit),
        FOREIGN KEY(site_id,client_id) REFERENCES oauth_clients(site_id,client_id) ON DELETE CASCADE
    )").statement().await?;
    tx.query("CREATE INDEX oauth_account ON oauth_connections(site_id,account_id)").statement().await?;
    tx.query("CREATE INDEX oauth_expiry ON oauth_connections(site_id,expires_at)").statement().await?;
    Ok(())
}
