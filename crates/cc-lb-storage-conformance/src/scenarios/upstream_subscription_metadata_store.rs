use std::sync::Arc;

use anyhow::{Result, ensure};
use cc_lb_aead::{AeadService, EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_control::subscription_metadata_hook::{
    MetadataRefreshRecords, store_organization_metadata, store_subscription_metadata,
};
use cc_lb_storage_api::{
    OAuthTokensCreate, OrganizationMetadataRecord, OrganizationMetadataStore, UpstreamCreate,
    UpstreamKind, UpstreamRecord, UpstreamStore, UpstreamSubscriptionMetadataRecord,
    UpstreamSubscriptionMetadataStore, UpstreamUpdate,
};
use uuid::Uuid;

use crate::harness::{ConformanceBackend, with_conformance_fixture};

pub async fn run_all<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: UpstreamSubscriptionMetadataStore,
{
    put_then_get(Arc::clone(&backend)).await?;
    update_overwrites(Arc::clone(&backend)).await?;
    list_returns_all_sorted(Arc::clone(&backend)).await?;
    conditional_oauth_write_rejects_replaced_and_deleted_credentials(Arc::clone(&backend)).await?;
    conditional_oauth_write_rejects_same_generation_metadata_publication(Arc::clone(&backend))
        .await?;
    plan_inputs_read_the_requested_accounts(Arc::clone(&backend)).await?;
    account_email_falls_back_only_for_a_sole_member(Arc::clone(&backend)).await?;
    refresh_keeps_the_account_until_a_new_sign_in(Arc::clone(&backend)).await?;
    missing_returns_none(backend).await
}

macro_rules! scenario {
    ($name:ident, $body:expr) => {
        pub async fn $name<B>(backend: Arc<B>) -> Result<()>
        where
            B: ConformanceBackend,
            B::Storage: UpstreamSubscriptionMetadataStore,
        {
            with_conformance_fixture(backend, $body).await
        }
    };
}

scenario!(put_then_get, |storage| async move {
    let record = record(upstream_id(2), Some("org-a"));
    storage.put_upstream_subscription_metadata(&record).await?;
    let loaded = storage
        .get_upstream_subscription_metadata(record.upstream_id)
        .await?;
    ensure!(loaded == Some(record), "record should round-trip");
    Ok(())
});

scenario!(update_overwrites, |storage| async move {
    let mut record = record(upstream_id(3), Some("org-a"));
    storage.put_upstream_subscription_metadata(&record).await?;
    record.organization_role = Some("admin".to_owned());
    record.workspace_role = Some("developer".to_owned());
    record.observed_at_unix_millis = 200;
    record.raw_roles = Some(r#"{"updated":true}"#.to_owned());
    storage.put_upstream_subscription_metadata(&record).await?;
    let loaded = storage
        .get_upstream_subscription_metadata(record.upstream_id)
        .await?;
    ensure!(loaded == Some(record), "new observation overwrites row");
    Ok(())
});

scenario!(list_returns_all_sorted, |storage| async move {
    let first = record(upstream_id(1), Some("org-a"));
    let second = record(upstream_id(2), Some("org-b"));
    storage.put_upstream_subscription_metadata(&second).await?;
    storage.put_upstream_subscription_metadata(&first).await?;
    let listed = storage.list_upstream_subscription_metadata().await?;
    ensure!(listed == [first, second], "list should sort by upstream id");
    Ok(())
});

scenario!(
    plan_inputs_read_the_requested_accounts,
    |storage| async move {
        storage
            .put_organization_metadata(&organization("org-a", "grace@example.test"))
            .await?;
        // 1 and 2 are two members of one organization, whose row names the one
        // read last.
        for (id, organization, email) in [
            (1, "org-a", Some("ada@example.test")),
            (2, "org-a", Some("grace@example.test")),
            (3, "org-missing", None),
            (4, "org-a", None),
            (5, "org-a", Some("other@example.test")),
        ] {
            let mut metadata = record(upstream_id(id), Some(organization));
            metadata.account_email = email.map(str::to_owned);
            storage
                .put_upstream_subscription_metadata(&metadata)
                .await?;
        }

        // 4 is another provider's upstream, 5 is not asked for, 6 has no row.
        let mut inputs = storage
            .list_upstream_subscription_plan_inputs(
                &[
                    upstream_id(1),
                    upstream_id(2),
                    upstream_id(3),
                    upstream_id(6),
                ],
                &[upstream_id(4)],
            )
            .await?;
        inputs.sort_by_key(|row| row.upstream_id);
        let seen = inputs
            .iter()
            .map(|row| {
                (
                    row.upstream_id,
                    row.organization_type.as_deref(),
                    row.account_email.as_deref(),
                    row.raw_bootstrap.is_some(),
                )
            })
            .collect::<Vec<_>>();
        ensure!(
            seen == [
                (
                    upstream_id(1),
                    Some("claude_max"),
                    Some("ada@example.test"),
                    false
                ),
                (
                    upstream_id(2),
                    Some("claude_max"),
                    Some("grace@example.test"),
                    false
                ),
                (upstream_id(3), None, None, false),
                (upstream_id(4), None, None, true),
            ],
            "unexpected plan inputs: {seen:?}"
        );
        Ok(())
    }
);

scenario!(
    account_email_falls_back_only_for_a_sole_member,
    |storage| async move {
        for (org, email) in [
            ("org-sole", "sole@example.test"),
            ("org-shared", "last@example.test"),
        ] {
            storage
                .put_organization_metadata(&organization(org, email))
                .await?;
        }
        // None of them has its own email yet, as after an upgrade.
        let mut upstreams = Vec::new();
        for (id, org) in [
            (301, "org-sole"),
            (302, "org-sole"),
            (303, "org-shared"),
            (304, "org-shared"),
        ] {
            upstreams.push(create_claude(storage.as_ref(), upstream_id(id)).await?);
            let mut metadata = record(upstream_id(id), Some(org));
            metadata.account_email = None;
            storage
                .put_upstream_subscription_metadata(&metadata)
                .await?;
        }
        // A deleted member no longer counts, a turned-off one does.
        storage
            .soft_delete(upstreams[1].id, upstreams[1].revision)
            .await?;
        let off = storage
            .update(
                upstreams[3].id,
                upstreams[3].revision,
                UpstreamUpdate {
                    enabled: Some(false),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;
        ensure!(
            shown_email(storage.as_ref(), upstream_id(301))
                .await?
                .as_deref()
                == Some("sole@example.test"),
            "a sole member uses the organization row"
        );
        for id in [303, 304] {
            ensure!(
                shown_email(storage.as_ref(), upstream_id(id))
                    .await?
                    .is_none(),
                "the organization row cannot tell two members apart"
            );
        }
        storage.soft_delete(off.id, off.revision).await?;
        ensure!(
            shown_email(storage.as_ref(), upstream_id(303))
                .await?
                .as_deref()
                == Some("last@example.test"),
            "the last member left uses the organization row"
        );
        Ok(())
    }
);

scenario!(
    refresh_keeps_the_account_until_a_new_sign_in,
    |storage| async move {
        let id = upstream_id(401);
        let upstream = create_claude(storage.as_ref(), id).await?;
        let read = MetadataRefreshRecords {
            subscription_metadata_record: record(id, Some("org-own")),
            organization_metadata_record: Some(OrganizationMetadataRecord {
                raw_profile: Some("{}".to_owned()),
                ..organization("org-own", "local@example.com")
            }),
        };
        // The profile read failed; the roles may still name the organization.
        let failed = |org: Option<&str>| {
            let mut metadata = record(id, org);
            metadata.account_email = None;
            metadata.observed_at_unix_millis = 200;
            MetadataRefreshRecords {
                subscription_metadata_record: metadata,
                organization_metadata_record: org.map(|org| OrganizationMetadataRecord {
                    account_email: None,
                    account_display_name: None,
                    organization_type: None,
                    observed_at_unix_millis: 200,
                    overage_credit_amount_minor_units: Some(7),
                    ..organization(org, "")
                }),
            }
        };
        let generation = upstream.oauth_token_generation;
        for records in [&read, &failed(Some("org-own")), &failed(None)] {
            ensure!(store_subscription_metadata(storage.as_ref(), generation, records).await?);
            store_organization_metadata(storage.as_ref(), records).await?;
        }
        let stored = storage
            .get_upstream_subscription_metadata(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("stored metadata"))?;
        ensure!(stored.account_email.as_deref() == Some("local@example.com"));
        ensure!(stored.organization_uuid.as_deref() == Some("org-own"));
        ensure!(stored.observed_at_unix_millis == 200);
        let org = storage
            .get_organization_metadata("org-own")
            .await?
            .ok_or_else(|| anyhow::anyhow!("stored organization"))?;
        ensure!(org.account_display_name.as_deref() == Some("Local"));
        ensure!(org.organization_type.as_deref() == Some("claude_max"));
        ensure!(org.overage_credit_amount_minor_units == Some(7));

        // A new sign-in may be another account, which the organization row of
        // a sole member does not name either.
        let signed_in = storage
            .store_oauth_tokens(id, upstream.revision, claude_tokens(id)?, false)
            .await?;
        ensure!(shown_email(storage.as_ref(), id).await?.is_none());
        ensure!(
            !store_subscription_metadata(storage.as_ref(), generation, &read).await?,
            "a read with the replaced credential must not be stored"
        );
        let generation = signed_in.oauth_token_generation;
        ensure!(
            store_subscription_metadata(storage.as_ref(), generation, &failed(Some("org-own")))
                .await?
        );
        ensure!(shown_email(storage.as_ref(), id).await?.is_none());
        ensure!(store_subscription_metadata(storage.as_ref(), generation, &read).await?);
        ensure!(shown_email(storage.as_ref(), id).await?.as_deref() == Some("local@example.com"));
        Ok(())
    }
);

scenario!(missing_returns_none, |storage| async move {
    ensure!(
        storage
            .get_upstream_subscription_metadata(upstream_id(99))
            .await?
            .is_none(),
        "unknown upstream should return none"
    );
    Ok(())
});

scenario!(
    conditional_oauth_write_rejects_replaced_and_deleted_credentials,
    |storage| async move {
        let id = upstream_id(101);
        let aead = AeadService::from_master_key([7; 32]);
        let token_bundle = |access_token: &str| OAuthTokenBundle {
            access_token: access_token.to_owned(),
            refresh_token: "synthetic-refresh".to_owned(),
            expires_at_unix_secs: 1_900_000_000,
            refresh_token_expires_at_unix_secs: None,
            account_id: Some("synthetic-metadata-account".to_owned()),
            project_id: None,
            oauth_profile: Default::default(),
            scopes: Vec::new(),
            never_refresh: false,
            muse: None,
        };
        let tokens =
            EncryptedOAuthTokens::encrypt(&aead, &token_bundle("initial-access"), id.as_bytes())?;
        let original = storage
            .create(UpstreamCreate {
                id,
                name: "conditional-metadata".to_owned(),
                kind: UpstreamKind::OpenaiOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens,
                    never_refresh: false,
                }),
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            })
            .await?;
        let mut old = record(id, None);
        old.raw_bootstrap =
            Some(r#"{"oauth_account":{"account_name":"Old Poll Name"}}"#.to_owned());
        ensure!(
            storage
                .compare_and_put_upstream_subscription_metadata(
                    &old,
                    original.oauth_token_generation,
                    None,
                )
                .await?,
            "the active generation must accept metadata"
        );
        let mut competing = old.clone();
        competing.raw_bootstrap =
            Some(r#"{"oauth_account":{"account_name":"Competing Poll Name"}}"#.to_owned());
        ensure!(
            !storage
                .compare_and_put_upstream_subscription_metadata(
                    &competing,
                    original.oauth_token_generation,
                    None,
                )
                .await?,
            "the second absent-snapshot writer must not replace the first"
        );
        ensure!(storage.get_upstream_subscription_metadata(id).await? == Some(old.clone()));
        let replacement = EncryptedOAuthTokens::encrypt(
            &aead,
            &token_bundle("same-account-reconnect-access"),
            id.as_bytes(),
        )?;
        let current = storage
            .store_oauth_tokens(id, original.revision, replacement, false)
            .await?;
        ensure!(
            current.oauth_token_generation > original.oauth_token_generation,
            "reconnect must rotate generation"
        );
        let mut fresh = record(id, None);
        fresh.raw_bootstrap =
            Some(r#"{"oauth_account":{"account_name":"Fresh Reconnect Name"}}"#.to_owned());
        fresh.observed_at_unix_millis = 200;
        storage.put_upstream_subscription_metadata(&fresh).await?;
        old.observed_at_unix_millis = 300;
        ensure!(
            !storage
                .compare_and_put_upstream_subscription_metadata(
                    &old,
                    original.oauth_token_generation,
                    Some(&fresh),
                )
                .await?,
            "old generation must decline even if its response arrives later"
        );
        ensure!(
            storage.get_upstream_subscription_metadata(id).await? == Some(fresh.clone()),
            "fresh reconnect metadata must survive the stale write"
        );
        let expected_fresh = fresh.clone();
        fresh.observed_at_unix_millis = 201;
        ensure!(
            storage
                .compare_and_put_upstream_subscription_metadata(
                    &fresh,
                    current.oauth_token_generation,
                    Some(&expected_fresh),
                )
                .await?,
            "current generation must still succeed"
        );
        ensure!(
            storage.get_upstream_subscription_metadata(id).await? == Some(fresh.clone()),
            "an unchanged snapshot must allow publishing an updated record"
        );
        storage.soft_delete(id, current.revision).await?;
        ensure!(
            !storage
                .compare_and_put_upstream_subscription_metadata(
                    &old,
                    current.oauth_token_generation,
                    Some(&fresh),
                )
                .await?,
            "a deleted upstream must decline even when its generation matches"
        );
        ensure!(
            storage.get_upstream_subscription_metadata(id).await? == Some(fresh),
            "declining a deleted upstream must not alter metadata"
        );
        let absent = record(upstream_id(102), None);
        ensure!(
            !storage
                .compare_and_put_upstream_subscription_metadata(&absent, 0, None)
                .await?,
            "a missing upstream must decline without inserting a row"
        );
        ensure!(
            storage
                .get_upstream_subscription_metadata(absent.upstream_id)
                .await?
                .is_none()
        );
        Ok(())
    }
);

scenario!(
    conditional_oauth_write_rejects_same_generation_metadata_publication,
    |storage| async move {
        for metadata_present in [false, true] {
            let id = upstream_id(if metadata_present { 202 } else { 201 });
            let aead = AeadService::from_master_key([7; 32]);
            let bundle = OAuthTokenBundle {
                access_token: "already-reconnected-synthetic-access".to_owned(),
                refresh_token: "synthetic-refresh".to_owned(),
                expires_at_unix_secs: 1_900_000_000,
                refresh_token_expires_at_unix_secs: None,
                account_id: Some("synthetic-metadata-account".to_owned()),
                project_id: None,
                oauth_profile: Default::default(),
                scopes: Vec::new(),
                never_refresh: false,
                muse: None,
            };
            let tokens = EncryptedOAuthTokens::encrypt(&aead, &bundle, id.as_bytes())?;
            let current = storage
                .create(UpstreamCreate {
                    id,
                    name: format!("metadata-publication-{metadata_present}"),
                    kind: UpstreamKind::OpenaiOauth,
                    base_url: None,
                    api_key_ciphertext: None,
                    oauth_tokens: Some(OAuthTokensCreate {
                        tokens,
                        never_refresh: false,
                    }),
                    warmup_enabled: false,
                    warmup_dialect_plugin: None,
                    workspace_id: None,
                    vertex: None,
                    vertex_credential_type: None,
                    vertex_quota_project_id: None,
                    api_key_access: None,
                })
                .await?;
            let mut old = record(id, None);
            old.raw_bootstrap =
                Some(r#"{"oauth_account":{"account_name":"Old Poll Name"}}"#.to_owned());
            if metadata_present {
                storage.put_upstream_subscription_metadata(&old).await?;
            }
            let snapshot = storage.get_upstream_subscription_metadata(id).await?;
            ensure!(
                snapshot.is_some() == metadata_present,
                "capture the metadata visible before enrichment"
            );
            let mut fresh = record(id, None);
            fresh.raw_bootstrap =
                Some(r#"{"oauth_account":{"account_name":"Fresh Reconnect Name"}}"#.to_owned());
            storage.put_upstream_subscription_metadata(&fresh).await?;
            ensure!(
                !storage
                    .compare_and_put_upstream_subscription_metadata(
                        &old,
                        current.oauth_token_generation,
                        snapshot.as_ref(),
                    )
                    .await?,
                "a same-generation reconnect metadata publication must invalidate the poll snapshot"
            );
            ensure!(
                storage.get_upstream_subscription_metadata(id).await? == Some(fresh.clone()),
                "fresh metadata must survive whether the original snapshot was absent or present"
            );
            let mut changed_roles = fresh.clone();
            changed_roles.organization_role = Some("new-role".to_owned());
            storage
                .put_upstream_subscription_metadata(&changed_roles)
                .await?;
            ensure!(
                !storage
                    .compare_and_put_upstream_subscription_metadata(
                        &old,
                        current.oauth_token_generation,
                        Some(&fresh),
                    )
                    .await?,
                "compare the full semantic record, not only the bootstrap"
            );
            ensure!(storage.get_upstream_subscription_metadata(id).await? == Some(changed_roles));
        }
        Ok(())
    }
);

fn record(
    upstream_id: Uuid,
    organization_uuid: Option<&str>,
) -> UpstreamSubscriptionMetadataRecord {
    UpstreamSubscriptionMetadataRecord {
        upstream_id,
        organization_uuid: organization_uuid.map(str::to_owned),
        organization_role: Some("member".to_owned()),
        workspace_role: Some("user".to_owned()),
        observed_at_unix_millis: 100,
        last_error: None,
        raw_roles: Some(r#"{"organization_role":"member"}"#.to_owned()),
        account_email: Some("local@example.com".to_owned()),
        raw_bootstrap: Some(r#"{"workspace":"default"}"#.to_owned()),
    }
}

fn organization(uuid: &str, email: &str) -> OrganizationMetadataRecord {
    OrganizationMetadataRecord {
        organization_uuid: uuid.to_owned(),
        organization_name: None,
        organization_type: Some("claude_max".to_owned()),
        rate_limit_tier: Some("tier-1".to_owned()),
        seat_tier: None,
        has_extra_usage_enabled: None,
        billing_type: None,
        subscription_created_at_unix_secs: None,
        account_email: Some(email.to_owned()),
        account_display_name: Some("Local".to_owned()),
        account_uuid: None,
        overage_credit_amount_minor_units: None,
        overage_credit_currency: None,
        overage_credit_granted: None,
        overage_credit_eligible: None,
        observed_at_unix_millis: 100,
        last_error: None,
        raw_profile: None,
        raw_overage_grant: None,
    }
}

fn claude_tokens(id: Uuid) -> Result<EncryptedOAuthTokens> {
    let bundle = OAuthTokenBundle {
        access_token: "synthetic-access".to_owned(),
        refresh_token: "synthetic-refresh".to_owned(),
        expires_at_unix_secs: 1_900_000_000,
        refresh_token_expires_at_unix_secs: None,
        account_id: None,
        project_id: None,
        oauth_profile: Default::default(),
        scopes: Vec::new(),
        never_refresh: false,
        muse: None,
    };
    Ok(EncryptedOAuthTokens::encrypt(
        &AeadService::from_master_key([7; 32]),
        &bundle,
        id.as_bytes(),
    )?)
}

async fn create_claude<S: UpstreamStore>(storage: &S, id: Uuid) -> Result<UpstreamRecord> {
    Ok(storage
        .create(UpstreamCreate {
            id,
            name: format!("claude-{id}"),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: Some(OAuthTokensCreate {
                tokens: claude_tokens(id)?,
                never_refresh: false,
            }),
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await?)
}

async fn shown_email<S: UpstreamSubscriptionMetadataStore>(
    storage: &S,
    id: Uuid,
) -> Result<Option<String>> {
    Ok(storage
        .list_upstream_subscription_plan_inputs(&[id], &[])
        .await?
        .pop()
        .and_then(|inputs| inputs.account_email))
}

fn upstream_id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}
