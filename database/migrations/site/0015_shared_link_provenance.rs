// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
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
    Ok(())
}
