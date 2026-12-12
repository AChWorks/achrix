// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(r"CREATE TABLE account_shared_link_history (
        account_id bigint NOT NULL REFERENCES accounts(id),
        account_epoch bigint NOT NULL,
        installation_id uuid NOT NULL,
        credential_id uuid NOT NULL,
        reason text NOT NULL,
        transfer_review text,
        retired_at timestamptz NOT NULL DEFAULT statement_timestamp(),
        PRIMARY KEY(account_id, account_epoch)
    )").statement().await?;
    tx.query("CREATE INDEX shared_link_transfer_review ON account_shared_link_history(transfer_review) WHERE transfer_review IS NOT NULL").statement().await?;
    Ok(())
}
