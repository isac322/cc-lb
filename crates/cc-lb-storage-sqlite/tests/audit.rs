use std::sync::Arc;

use cc_lb_clock::TestClock;
use cc_lb_storage_api::{AuditCategory, AuditEntry, AuditPageQuery, AuditQueryScope, AuditStore};

const NOW: u64 = 10_000;
const AUTHORITY: &str = "https://identity.example";
const SUBJECT: &str = "alice";

async fn storage() -> (tempfile::TempDir, cc_lb_storage_sqlite::SqliteStorage) {
    let directory = tempfile::tempdir().expect("tempdir");
    let storage = super::common::templated_sqlite_storage(
        &directory.path().join("audit.sqlite"),
        Arc::new(TestClock::new_at_secs(NOW)),
    )
    .await
    .expect("migrate sqlite");
    (directory, storage)
}

fn audit_entry(request_id: &str, ts: u64, authority: &str, subject: &str) -> AuditEntry {
    AuditEntry {
        ts,
        request_id: request_id.to_owned(),
        principal_id: "target-principal".to_owned(),
        route: "/admin/v1/audit-test".to_owned(),
        upstream: "admin".to_owned(),
        status: 200,
        actor: Some(format!("{subject}@example.com")),
        actor_authority: Some(authority.to_owned()),
        actor_subject: Some(subject.to_owned()),
        actor_kind: Some("human".to_owned()),
        actor_email: Some(format!("{subject}@example.com")),
        ..Default::default()
    }
}

fn request_ids(entries: &[AuditEntry]) -> Vec<&str> {
    entries
        .iter()
        .map(|entry| entry.request_id.as_str())
        .collect()
}

#[tokio::test]
async fn query_audit_by_actor_filters_before_limit() {
    let (_directory, storage) = storage().await;
    let entries = [
        audit_entry("other-subject-older", NOW, AUTHORITY, "bob"),
        audit_entry(
            "other-authority-older",
            NOW + 1,
            "https://other.example",
            SUBJECT,
        ),
        audit_entry("alice-first", NOW + 2, AUTHORITY, SUBJECT),
        audit_entry("other-subject-newer", NOW + 3, AUTHORITY, "bob"),
        audit_entry("alice-second", NOW + 4, AUTHORITY, SUBJECT),
        audit_entry("alice-third", NOW + 5, AUTHORITY, SUBJECT),
    ];
    for entry in &entries {
        storage.append_audit(entry).await.expect("append audit");
    }

    let rows = storage
        .query_audit_by_actor(AUTHORITY, SUBJECT, NOW, NOW + 5, 2)
        .await
        .expect("query audit by actor");

    assert_eq!(
        rows.iter()
            .map(|entry| entry.request_id.as_str())
            .collect::<Vec<_>>(),
        ["alice-first", "alice-second"]
    );
    assert!(rows.iter().all(|entry| {
        entry.actor_authority.as_deref() == Some(AUTHORITY)
            && entry.actor_subject.as_deref() == Some(SUBJECT)
            && entry.actor_kind.as_deref() == Some("human")
            && entry.actor_email.as_deref() == Some("alice@example.com")
    }));
}

#[tokio::test]
async fn append_audit_entries_preserves_append_order() {
    let (_directory, storage) = storage().await;
    let entries = [
        audit_entry("first-newer", NOW + 2, AUTHORITY, SUBJECT),
        audit_entry("second-backfilled", NOW, AUTHORITY, SUBJECT),
        audit_entry("third-same-timestamp", NOW + 2, AUTHORITY, SUBJECT),
    ];
    storage
        .append_audit_entries(&entries)
        .await
        .expect("append audit entries");

    let rows = storage
        .query_recent_audit(AuditQueryScope::All, NOW, NOW + 2, 10, false)
        .await
        .expect("query recent audit");

    // Newest first; the timestamp tie is broken by reverse append order.
    assert_eq!(
        request_ids(&rows),
        ["third-same-timestamp", "first-newer", "second-backfilled"]
    );
}

#[tokio::test]
async fn query_recent_audit_limits_after_latest_ordering() {
    let (_directory, storage) = storage().await;
    let mut entries = Vec::with_capacity(208);
    for index in 0..203 {
        entries.push(audit_entry(
            &format!("request-{index:03}"),
            NOW + index,
            AUTHORITY,
            SUBJECT,
        ));
    }
    entries.push(audit_entry("late-backfill", NOW + 1, AUTHORITY, SUBJECT));
    entries.push(audit_entry(
        "latest-tie-first",
        NOW + 202,
        AUTHORITY,
        SUBJECT,
    ));
    entries.push(audit_entry(
        "latest-tie-second",
        NOW + 202,
        AUTHORITY,
        SUBJECT,
    ));
    entries.push(audit_entry("before-range", NOW - 1, AUTHORITY, SUBJECT));
    entries.push(audit_entry("after-range", NOW + 203, AUTHORITY, SUBJECT));
    storage
        .append_audit_entries(&entries)
        .await
        .expect("append audit entries");

    let rows = storage
        .query_recent_audit(AuditQueryScope::All, NOW, NOW + 202, 200, false)
        .await
        .expect("query recent audit");

    assert_eq!(rows.len(), 200);
    assert_eq!(
        &request_ids(&rows)[..3],
        ["latest-tie-second", "latest-tie-first", "request-202"]
    );
    assert_eq!(rows.last().unwrap().request_id, "request-005");
    assert!(rows.iter().all(|entry| {
        !matches!(
            entry.request_id.as_str(),
            "late-backfill" | "before-range" | "after-range"
        )
    }));
}

#[tokio::test]
async fn query_recent_audit_filters_before_limit() {
    let (_directory, storage) = storage().await;
    let mut other_principal_actor_match = audit_entry("actor-match-old", NOW, AUTHORITY, SUBJECT);
    other_principal_actor_match.principal_id = "other-principal".to_owned();
    let principal_match_old = audit_entry("principal-match-old", NOW + 1, AUTHORITY, "bob");
    let mut other_authority =
        audit_entry("other-authority", NOW + 2, "https://other.example", SUBJECT);
    other_authority.principal_id = "other-principal".to_owned();
    let principal_match_new = audit_entry("principal-match-new", NOW + 3, AUTHORITY, "bob");
    let mut other_principal_actor_match_new =
        audit_entry("actor-match-new", NOW + 4, AUTHORITY, SUBJECT);
    other_principal_actor_match_new.principal_id = "other-principal".to_owned();
    let mut newest_decoy = audit_entry("newest-decoy", NOW + 5, AUTHORITY, "bob");
    newest_decoy.principal_id = "other-principal".to_owned();
    storage
        .append_audit_entries(&[
            other_principal_actor_match,
            principal_match_old,
            other_authority,
            principal_match_new,
            other_principal_actor_match_new,
            newest_decoy,
        ])
        .await
        .expect("append audit entries");

    let principal_rows = storage
        .query_recent_audit(
            AuditQueryScope::Principal("target-principal"),
            NOW,
            NOW + 5,
            2,
            false,
        )
        .await
        .expect("query recent audit by principal");
    assert_eq!(
        request_ids(&principal_rows),
        ["principal-match-new", "principal-match-old"]
    );

    let actor_rows = storage
        .query_recent_audit(
            AuditQueryScope::Actor {
                authority: AUTHORITY,
                subject: SUBJECT,
            },
            NOW,
            NOW + 5,
            2,
            false,
        )
        .await
        .expect("query recent audit by actor");
    assert_eq!(
        request_ids(&actor_rows),
        ["actor-match-new", "actor-match-old"]
    );
}

#[tokio::test]
async fn query_recent_audit_returns_empty_for_zero_limit_or_inverted_range() {
    let (_directory, storage) = storage().await;
    storage
        .append_audit(&audit_entry("present", NOW, AUTHORITY, SUBJECT))
        .await
        .expect("append audit");

    let zero_limit = storage
        .query_recent_audit(AuditQueryScope::All, u64::MAX, u64::MAX, 0, true)
        .await
        .expect("query recent audit with zero limit");
    assert!(zero_limit.is_empty());

    let inverted = storage
        .query_recent_audit(AuditQueryScope::All, NOW + 1, NOW, 10, true)
        .await
        .expect("query recent audit with inverted range");
    assert!(inverted.is_empty());
}

#[tokio::test]
async fn query_recent_audit_admin_only_filters_before_limit() {
    let (_directory, storage) = storage().await;

    // Reproduces the observed failure: one older admin action followed by more
    // newer non-admin rows than the query limit.
    let mut admin_old = audit_entry("admin-action-old", NOW, AUTHORITY, SUBJECT);
    admin_old.admin_action = Some("principal_update".to_owned());
    let mut admin_new = audit_entry("admin-action-new", NOW + 300, AUTHORITY, SUBJECT);
    admin_new.admin_action = Some("config_apply".to_owned());
    let mut bob_admin = audit_entry("bob-admin", NOW + 299, AUTHORITY, "bob");
    bob_admin.admin_action = Some("upstream_update".to_owned());
    let mut other_principal_admin =
        audit_entry("other-principal-admin", NOW + 298, AUTHORITY, SUBJECT);
    other_principal_admin.principal_id = "other-principal".to_owned();
    other_principal_admin.admin_action = Some("principal_disable".to_owned());

    let mut entries = vec![admin_old];
    for index in 0..250 {
        entries.push(audit_entry(
            &format!("nonadmin-{index:03}"),
            NOW + 1 + index,
            AUTHORITY,
            SUBJECT,
        ));
    }
    entries.push(bob_admin);
    entries.push(other_principal_admin);
    entries.push(admin_new);
    storage
        .append_audit_entries(&entries)
        .await
        .expect("append audit entries");

    // Default queries keep returning non-admin rows.
    let default_rows = storage
        .query_recent_audit(AuditQueryScope::All, NOW, NOW + 300, 200, false)
        .await
        .expect("query recent audit default");
    assert_eq!(default_rows.len(), 200);
    // The older admin action is pushed past the limit by newer non-admin rows.
    assert!(
        default_rows
            .iter()
            .all(|entry| entry.request_id != "admin-action-old")
    );
    assert!(
        default_rows
            .iter()
            .any(|entry| entry.admin_action.is_none())
    );
    // The older admin action survives the limit once admin_only filters first.
    let admin_rows = storage
        .query_recent_audit(AuditQueryScope::All, NOW, NOW + 300, 200, true)
        .await
        .expect("query recent audit admin only");
    assert_eq!(
        request_ids(&admin_rows),
        [
            "admin-action-new",
            "bob-admin",
            "other-principal-admin",
            "admin-action-old"
        ]
    );

    // Scope filters still apply on top of the admin predicate.
    let principal_admin_rows = storage
        .query_recent_audit(
            AuditQueryScope::Principal("target-principal"),
            NOW,
            NOW + 300,
            200,
            true,
        )
        .await
        .expect("query recent audit admin only by principal");
    assert_eq!(
        request_ids(&principal_admin_rows),
        ["admin-action-new", "bob-admin", "admin-action-old"]
    );

    let actor_admin_rows = storage
        .query_recent_audit(
            AuditQueryScope::Actor {
                authority: AUTHORITY,
                subject: SUBJECT,
            },
            NOW,
            NOW + 300,
            200,
            true,
        )
        .await
        .expect("query recent audit admin only by actor");
    assert_eq!(
        request_ids(&actor_admin_rows),
        [
            "admin-action-new",
            "other-principal-admin",
            "admin-action-old"
        ]
    );

    // Time bounds still apply on top of the admin predicate.
    let bounded_admin_rows = storage
        .query_recent_audit(AuditQueryScope::All, NOW + 1, NOW + 299, 200, true)
        .await
        .expect("query recent audit admin only bounded");
    assert_eq!(
        request_ids(&bounded_admin_rows),
        ["bob-admin", "other-principal-admin"]
    );
}

#[tokio::test]
async fn audit_page_classifies_and_filters_before_limit() {
    use AuditCategory::{Auth, Read, Write};

    let (_directory, storage) = storage().await;
    let actions = [
        (Some("config_apply"), Some(Write)),
        (Some("keys_read(key=a, fields=(x,y))"), Some(Read)),
        (Some("keys_list"), Some(Read)),
        (Some("usage_query"), Some(Read)),
        (Some("usage_export"), Some(Read)),
        (Some("report_download"), Some(Read)),
        (Some("config_validate"), Some(Read)),
        (Some("plugin_poll"), Some(Read)),
        (Some("auth_read"), Some(Auth)),
        (Some("authz_list(reason=a\nb)"), Some(Auth)),
        (Some("federation_token_exchange_export"), Some(Auth)),
        (Some("federationXtoken_exchange"), Some(Write)),
        (Some("authXevent"), Some(Write)),
        (Some("configXread"), Some(Write)),
        (Some("config_READ"), Some(Write)),
        (Some("config_read(incomplete"), Some(Write)),
        (Some("config_read() extra"), Some(Write)),
        (Some("(args)_read"), Some(Read)),
        (None, None),
    ];
    let entries = actions
        .iter()
        .enumerate()
        .map(|(index, (action, _))| AuditEntry {
            admin_action: action.map(str::to_owned),
            ..audit_entry(&index.to_string(), NOW, AUTHORITY, SUBJECT)
        })
        .collect::<Vec<_>>();
    storage.append_audit_entries(&entries).await.unwrap();
    let query = AuditPageQuery {
        scope: AuditQueryScope::Principal("target-principal"),
        since: NOW,
        until: NOW,
        limit: actions.len(),
        admin_only: false,
        category: None,
        before: None,
    };
    let all = storage.query_audit_page(query).await.unwrap();
    assert_eq!(all.entries.len(), actions.len());
    assert!(all.next_cursor.is_none());
    for (entry, (action, expected)) in all.entries.iter().zip(actions.iter().rev()) {
        assert_eq!(entry.entry.admin_action.as_deref(), *action);
        assert_eq!(entry.category, *expected);
    }

    for category in [Write, Read, Auth] {
        let expected = actions
            .iter()
            .rev()
            .filter_map(|(action, expected)| (*expected == Some(category)).then_some(*action))
            .collect::<Vec<_>>();
        let first = storage
            .query_audit_page(AuditPageQuery {
                category: Some(category),
                limit: 1,
                ..query
            })
            .await
            .unwrap();
        assert_eq!(first.entries.len(), 1);
        assert_eq!(first.entries[0].entry.admin_action.as_deref(), expected[0]);
        let cursor = first.next_cursor.expect("more events in this category");
        let tail = storage
            .query_audit_page(AuditPageQuery {
                category: Some(category),
                before: Some(cursor),
                ..query
            })
            .await
            .unwrap();
        assert_eq!(
            tail.entries
                .iter()
                .map(|entry| entry.entry.admin_action.as_deref())
                .collect::<Vec<_>>(),
            expected[1..]
        );
        assert!(tail.next_cursor.is_none());
    }
}

#[tokio::test]
async fn query_recent_audit_admin_action_route_filters_before_limit() {
    let (_directory, storage) = storage().await;
    let action = "upstream_limit_reset_claim";
    let route = "/admin/v1/upstreams/target/limit-resets/claim";
    let claim = |request_id: &str, ts: u64| AuditEntry {
        admin_action: Some(action.to_owned()),
        route: route.to_owned(),
        ..audit_entry(request_id, ts, AUTHORITY, SUBJECT)
    };
    let mut entries = vec![
        claim("before-range", NOW - 1),
        claim("target-tie-first", NOW + 2),
        claim("target-tie-second", NOW + 2),
        claim("after-range", NOW + 100),
    ];
    for index in 0..6 {
        let mut unrelated_action = claim(&format!("other-action-{index}"), NOW + 10 + index);
        unrelated_action.admin_action = Some("upstream_update".to_owned());
        entries.push(unrelated_action);
        let mut other_upstream = claim(&format!("other-upstream-{index}"), NOW + 20 + index);
        other_upstream.route = "/admin/v1/upstreams/other/limit-resets/claim".to_owned();
        entries.push(other_upstream);
    }
    let mut non_admin = claim("non-admin", NOW + 30);
    non_admin.admin_action = None;
    entries.push(non_admin);
    // Append order must not override timestamp ordering.
    entries.push(claim("target-old", NOW));
    storage
        .append_audit_entries(&entries)
        .await
        .expect("append audit entries");

    let scope = AuditQueryScope::AdminActionRoute { action, route };
    for admin_only in [false, true] {
        let limited = storage
            .query_recent_audit(scope, NOW, NOW + 50, 2, admin_only)
            .await
            .expect("query limited admin action route");
        assert_eq!(
            request_ids(&limited),
            ["target-tie-second", "target-tie-first"]
        );

        let all_matches = storage
            .query_recent_audit(scope, NOW, NOW + 50, 10, admin_only)
            .await
            .expect("query bounded admin action route");
        assert_eq!(
            request_ids(&all_matches),
            ["target-tie-second", "target-tie-first", "target-old"]
        );

        let same_timestamp = storage
            .query_recent_audit(scope, NOW + 2, NOW + 2, 10, admin_only)
            .await
            .expect("query inclusive admin action route bounds");
        assert_eq!(
            request_ids(&same_timestamp),
            ["target-tie-second", "target-tie-first"]
        );
    }
}
