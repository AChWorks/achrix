// SPDX-License-Identifier: MPL-2.0
//! Installation-local trust, never included in a portable site.
use laravel::db::Transaction;

pub(super) async fn initialize(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for sql in [
        "CREATE TABLE oauth_owners (
            site_id uuid REFERENCES sites(id) ON DELETE CASCADE,
            enabled boolean NOT NULL,
            owner_key text GENERATED ALWAYS AS (COALESCE('site:' || site_id::text, 'control')) STORED PRIMARY KEY
        )",
        "CREATE TABLE oauth_clients (
            owner_key text NOT NULL REFERENCES oauth_owners(owner_key) ON DELETE CASCADE,
            client_id text NOT NULL,
            registration uuid UNIQUE NOT NULL DEFAULT gen_random_uuid(),
            redirect_uris jsonb NOT NULL,
            source text NOT NULL CHECK(source IN ('manual','cimd')),
            PRIMARY KEY(owner_key,client_id)
        )",
        // A pending decision has no code and cannot enroll a client.
        // From approval on, removing the registration cascades to all grants.
        "CREATE TABLE oauth_connections (
            id uuid PRIMARY KEY,
            owner_key text NOT NULL REFERENCES oauth_owners(owner_key) ON DELETE CASCADE,
            client_id text NOT NULL,
            resource text NOT NULL,
            account_id bigint NOT NULL,
            identity_digest text NOT NULL,
            scope text NOT NULL CHECK(scope<>''),
            redirect_uri text NOT NULL,
            code_digest text UNIQUE,
            challenge text NOT NULL,
            token_digest text UNIQUE,
            expires_at timestamptz NOT NULL,
            renewable boolean NOT NULL,
            grant_expires_at timestamptz,
            refresh_digest text,
            access_scope text CHECK (access_scope <> ''),
            CHECK ((token_digest IS NULL) = (access_scope IS NULL)),
            CHECK ((refresh_digest IS NULL) = (grant_expires_at IS NULL)),
            CHECK (refresh_digest IS NULL OR (renewable AND token_digest IS NOT NULL)),
            CHECK (token_digest IS NULL OR code_digest IS NOT NULL),
            enrolled_client_id text GENERATED ALWAYS AS
                (CASE WHEN code_digest IS NOT NULL THEN client_id END) STORED,
            FOREIGN KEY(owner_key,enrolled_client_id) REFERENCES oauth_clients(owner_key,client_id) ON DELETE CASCADE
        )",
        "CREATE INDEX oauth_account ON oauth_connections(owner_key,account_id)",
        "CREATE INDEX oauth_expiry ON oauth_connections(owner_key,(COALESCE(grant_expires_at,expires_at)))",
        // Keep every spent digest for replay detection until the grant ends.
        "CREATE TABLE oauth_refresh_tokens (
            digest text PRIMARY KEY,
            connection_id uuid NOT NULL REFERENCES oauth_connections(id) ON DELETE CASCADE
        )",
        "CREATE INDEX oauth_refresh_connection ON oauth_refresh_tokens(connection_id)",
    ] {
        tx.query(sql).statement().await?;
    }
    Ok(())
}
