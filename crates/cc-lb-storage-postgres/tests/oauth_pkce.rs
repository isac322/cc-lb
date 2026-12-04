use std::sync::Arc;

use crate::pg_test_support::IsolatedPg;
use anyhow::{Result, ensure};
use cc_lb_clock::TestClock;
use cc_lb_storage_api::{MetaStore, OAuthPkceStore, StoredOAuthPkceFlow};
use cc_lb_storage_postgres::PostgresStorage;

#[tokio::test]
async fn stale_poll_cannot_replace_or_delete_completed_or_consumed_flow() -> Result<()> {
    let Ok(url) = std::env::var("CI_POSTGRES_URL").or_else(|_| std::env::var("PG_URL")) else {
        eprintln!("skip: CI_POSTGRES_URL or PG_URL is required");
        return Ok(());
    };
    let fixture = IsolatedPg::create_templated(&url).await?;
    let result = async {
        let pool = fixture.pool(2).await?;
        let storage = PostgresStorage::new(pool, Arc::new(TestClock::new_at_secs(100)));
        storage.initialize().await?;
        let mut flow = StoredOAuthPkceFlow {
            state_token: "device-flow".to_owned(),
            encrypted_payload: b"pending".to_vec(),
            created_at_unix_secs: 100,
            expires_at_unix_secs: 200,
        };
        storage.put_pkce_flow(&flow).await?;
        let key = flow.state_token.clone();
        let (first, second) = tokio::join!(
            storage.replace_pkce_flow_if_current(&key, b"pending", b"complete-1"),
            storage.replace_pkce_flow_if_current(&key, b"pending", b"complete-2"),
        );
        let first = first?;
        ensure!(
            first != second?,
            "exactly one completion must replace the snapshot"
        );
        ensure!(
            !storage
                .replace_pkce_flow_if_current(&key, b"pending", b"pending again")
                .await?
        );
        ensure!(
            !storage
                .delete_pkce_flow_if_current(&key, b"pending")
                .await?
        );
        flow.encrypted_payload = if first {
            b"complete-1".to_vec()
        } else {
            b"complete-2".to_vec()
        };
        ensure!(storage.get_pkce_flow(&key, 150).await?.as_ref() == Some(&flow));
        let (first, second) = tokio::join!(
            storage.delete_pkce_flow_if_current(&key, &flow.encrypted_payload),
            storage.delete_pkce_flow_if_current(&key, &flow.encrypted_payload),
        );
        ensure!(
            first? != second?,
            "exactly one consumer must delete the snapshot"
        );
        ensure!(
            !storage
                .replace_pkce_flow_if_current(&key, b"pending", b"pending again")
                .await?
        );
        ensure!(storage.get_pkce_flow(&key, 150).await?.is_none());
        ensure!(storage.insert_pkce_flow_if_absent(&flow).await?);
        let mut stale = flow.clone();
        stale.encrypted_payload = b"pending again".to_vec();
        ensure!(!storage.insert_pkce_flow_if_absent(&stale).await?);
        ensure!(storage.get_pkce_flow(&key, 150).await?.as_ref() == Some(&flow));
        Ok(())
    }
    .await;
    fixture.drop().await?;
    result
}
