use clap::{Parser, error::ErrorKind};

use crate::cli::{Cli, Command};

#[test]
fn replacement_requires_cas_and_exclusive_credentials() {
    let command = [
        "cc-lb",
        "admin-profile",
        "replace",
        "--config",
        "intended.toml",
    ];
    assert_eq!(
        Cli::try_parse_from(command).unwrap_err().kind(),
        ErrorKind::MissingRequiredArgument
    );
    let command = command.into_iter().chain([
        "--expected-fingerprint",
        "stored",
        "--expected-settings-etag",
        "1",
    ]);
    let both = command.clone().chain([
        "--preflight-bearer-file",
        "bearer",
        "--preflight-access-jwt-file",
        "access-jwt",
    ]);
    assert_eq!(
        Cli::try_parse_from(both).unwrap_err().kind(),
        ErrorKind::ArgumentConflict
    );
    let without_jwt = command
        .clone()
        .chain(["--preflight-access-provider", "access"]);
    assert_eq!(
        Cli::try_parse_from(without_jwt).unwrap_err().kind(),
        ErrorKind::MissingRequiredArgument
    );
    let jwt = command.chain([
        "--preflight-access-jwt-file",
        "access-jwt",
        "--preflight-access-provider",
        "access",
    ]);
    assert!(matches!(
        Cli::try_parse_from(jwt).unwrap().command,
        Some(Command::AdminProfile { .. })
    ));
}

#[cfg(feature = "storage-sqlite")]
mod sqlite {
    use std::{path::PathBuf, sync::Arc};

    use cc_lb_admin::rbac::reconcile_startup;
    use cc_lb_clock::SystemClock;
    use cc_lb_storage_api::{MetaStore, RbacStore};
    use cc_lb_storage_sqlite::open_sqlite;
    use tempfile::TempDir;

    use super::*;
    use crate::cli::admin_profile::{load_config, run};
    use cc_lb_admin::rbac::AdmissionProfile;
    use serde_json::{Value, json};

    fn fixture_config(dir: &TempDir, audience: &str) -> (PathBuf, PathBuf) {
        let config = dir.path().join(format!("{audience}.toml"));
        let db = dir.path().join("policy.db");
        std::fs::write(
            &config,
            format!(
                r#"
[storage]
kind = "sqlite"
path = "{}"

[[admin.auth.providers]]
kind = "cloudflare_access"
id = "access"
team_domain = "https://identity.example"
audiences = ["{audience}"]
"#,
                db.display()
            ),
        )
        .unwrap();
        (config, db)
    }

    async fn invoke(args: &[&str]) -> anyhow::Result<Value> {
        let cli = Cli::try_parse_from(
            ["cc-lb", "admin-profile"]
                .into_iter()
                .chain(args.iter().copied()),
        )
        .unwrap();
        let Some(Command::AdminProfile { command }) = cli.command else {
            panic!("expected an admin-profile command")
        };
        let mut output = Vec::new();
        run(command, Arc::new(SystemClock), &mut output).await?;
        Ok(serde_json::from_slice(&output)?)
    }

    #[tokio::test]
    async fn m_fp_show_reports_drift_without_adopting_then_replace_updates_settings() {
        let dir = tempfile::tempdir().unwrap();
        let (old, db) = fixture_config(&dir, "old");
        let (next, _) = fixture_config(&dir, "next");
        let store = open_sqlite(&format!("sqlite://{}", db.display()), Arc::new(SystemClock))
            .await
            .unwrap();
        store.initialize().await.unwrap();
        reconcile_startup(&store, &load_config(&old).unwrap().admin.auth, 1)
            .await
            .unwrap();
        let before = store.rbac_snapshot().await.unwrap();
        let fingerprint = before
            .settings
            .admission_profile_fingerprint
            .as_deref()
            .unwrap();
        store.pool().close().await;
        // An initialized SQLite backup need not be in WAL mode.
        let inspect = sqlx::SqlitePool::connect(&format!("sqlite://{}", db.display()))
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("PRAGMA journal_mode = DELETE")
                .fetch_one(&inspect)
                .await
                .unwrap(),
            "delete"
        );
        let new_profile =
            AdmissionProfile::from_config(&load_config(&next).unwrap().admin.auth).unwrap();
        let next = next.to_str().unwrap();
        assert_ne!(new_profile.fingerprint(), fingerprint);
        let diff = invoke(&["show", "--config", next]).await.unwrap();
        assert_eq!(
            diff,
            json!({
                "loaded_fingerprint": new_profile.fingerprint(),
                "stored_fingerprint": fingerprint,
                "settings_etag": before.settings.etag,
                "mode": "off",
            })
        );
        let writer = cc_lb_storage_sqlite::open_sqlite_for_operator(
            &format!("sqlite://{}", db.display()),
            Arc::new(SystemClock),
            false,
        )
        .await
        .unwrap();
        assert_eq!(writer.rbac_snapshot().await.unwrap(), before);

        let committed = invoke(&[
            "replace",
            "--config",
            next,
            "--expected-fingerprint",
            fingerprint,
            "--expected-settings-etag",
            &before.settings.etag.to_string(),
        ])
        .await
        .unwrap();
        assert_eq!(
            committed,
            json!({
                "loaded_fingerprint": new_profile.fingerprint(),
                "stored_fingerprint": new_profile.fingerprint(),
                "settings_etag": before.settings.etag + 1,
                "mode": "off",
            })
        );
        assert_eq!(
            invoke(&["show", "--config", next]).await.unwrap(),
            committed
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("PRAGMA journal_mode")
                .fetch_one(&inspect)
                .await
                .unwrap(),
            "delete"
        );
    }

    #[tokio::test]
    async fn m_fp_commands_refuse_missing_or_unmigrated_databases_without_initializing() {
        let dir = tempfile::tempdir().unwrap();
        let (config, db) = fixture_config(&dir, "new");
        let config = config.to_str().unwrap();
        let show = &["show", "--config", config][..];
        let replace = &[
            "replace",
            "--config",
            config,
            "--expected-fingerprint",
            "stored",
            "--expected-settings-etag",
            "0",
        ][..];
        for args in [show, replace] {
            let error = invoke(args).await.unwrap_err().to_string();
            assert!(
                error.contains("cannot open existing SQLite database"),
                "{error}"
            );
            assert!(!db.exists());
        }
        let empty = open_sqlite(&format!("sqlite://{}", db.display()), Arc::new(SystemClock))
            .await
            .unwrap();
        for args in [show, replace] {
            let error = invoke(args).await.unwrap_err().to_string();
            assert!(
                error.contains("cannot verify existing database schema"),
                "{error}"
            );
        }
        let migrated: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_schema WHERE name = '_sqlx_migrations'",
        )
        .fetch_one(empty.pool())
        .await
        .unwrap();
        assert_eq!(migrated, 0);
    }
}
