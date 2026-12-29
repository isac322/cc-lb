use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cc_lb_config::{
    ADMIN_AUTH_PROVIDERS_JSON_ENV, Config, ConfigEnvOverride, ConfigError, DEFAULT_SQLITE_PATH,
    STORAGE_URL_REDACTION_SENTINEL, StorageConfig,
};
use cc_lb_storage_api::{ConfigDraftState, HistoryEntry, Storage, StorageError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use thiserror::Error;
use tracing_subscriber::EnvFilter;

use crate::{AdminState, StartupConfigOverrides};

const INVALID_DRAFT_TTL_SECS: u64 = 24 * 60 * 60;
const DATA_DIR_ENV: &str = "CC_LB_DATA_DIR";
const ANTIGRAVITY_CLIENT_SECRET_POINTER: &str = "/oauth/antigravity/client_secret";
/// Stands in the config history for a value that may carry a credential in a
/// URL. Unlike `STORAGE_URL_REDACTION_SENTINEL` it never means "unchanged":
/// a draft that still holds it is refused.
const HIDDEN_URL_MARKER: &str = "__CC_LB_HIDDEN_URL__";

#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("storage unavailable")]
    StorageUnavailable,
    #[error(transparent)]
    Storage(StorageError),
    #[error("stale draft revision")]
    StaleDraftRevision { current: u64 },
    #[error("draft revision has not been validated")]
    DraftNotValidated,
    #[error("config file changed")]
    FileChanged { current_fingerprint: Option<String> },
    #[error("config file is not writable: {0}")]
    FileNotWritable(String),
    #[error("config path is not configured")]
    ConfigPathMissing,
    #[error("no saved version has this revision")]
    VersionNotFound,
    #[error("this version was saved without its contents")]
    VersionWithoutConfig,
    #[error("{0} is deployment-owned and cannot be changed in the config editor")]
    DeploymentOwned(&'static str),
    #[error("configuration validation failed")]
    Validation(Box<ConfigValidationReport>),
    #[error("config I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("schema serialization failed: {0}")]
    Schema(#[from] serde_json::Error),
}

impl From<StorageError> for SettingsError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConfigFileMode {
    Writable,
    ReadOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigFileInfo {
    pub path: String,
    pub exists: bool,
    pub mode: ConfigFileMode,
    pub reason: Option<String>,
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigOverrideInfo {
    pub path: String,
    pub source: String,
    pub name: String,
    pub sensitive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_value: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConfigValidationSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigValidationIssue {
    pub path: String,
    pub code: String,
    pub message: String,
    pub severity: ConfigValidationSeverity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigValidationResult {
    pub valid: bool,
    pub issues: Vec<ConfigValidationIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigValidationReport {
    pub revision: u64,
    pub file: ConfigValidationResult,
    pub effective: ConfigValidationResult,
    pub filesystem: Vec<ConfigValidationIssue>,
    pub overrides: Vec<ConfigValidationIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigEditorResponse {
    pub schema: Value,
    pub default_config: Value,
    pub file_config: Value,
    pub effective_config: Value,
    pub draft: Option<Value>,
    pub revision: u64,
    pub last_validated_revision: Option<u64>,
    pub last_validation: Option<Value>,
    pub saved_at_unix_secs: Option<u64>,
    pub file: ConfigFileInfo,
    pub overrides: Vec<ConfigOverrideInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutConfigDraftRequest {
    pub draft: Value,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutConfigDraftResponse {
    pub revision: u64,
    pub saved_at_unix_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidateConfigDraftRequest {
    pub expected_revision: u64,
    #[serde(default)]
    pub storage_url_replacement: Option<String>,
    #[serde(default)]
    pub storage_listener_url_replacement: Option<String>,
    #[serde(default)]
    pub antigravity_client_secret_replacement: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveConfigFileRequest {
    pub expected_revision: u64,
    pub expected_fingerprint: Option<String>,
    #[serde(default)]
    pub storage_url_replacement: Option<String>,
    #[serde(default)]
    pub storage_listener_url_replacement: Option<String>,
    #[serde(default)]
    pub antigravity_client_secret_replacement: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadConfigDraftRequest {
    pub expected_revision: u64,
    #[serde(default)]
    pub storage_url_replacement: Option<String>,
    #[serde(default)]
    pub storage_listener_url_replacement: Option<String>,
    #[serde(default)]
    pub antigravity_client_secret_replacement: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveConfigFileResponse {
    pub revision: u64,
    pub saved_at_unix_secs: u64,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigHistoryResponse {
    pub entries: Vec<ConfigHistoryItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigHistoryItem {
    pub revision: u64,
    pub saved_at_unix_secs: u64,
    /// Whether `GET /admin/v1/config/history/{revision}` returns its contents.
    pub has_config: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigVersionResponse {
    pub revision: u64,
    pub saved_at_unix_secs: u64,
    /// The saved file, with the same redaction marker as the editor.
    pub config: Value,
}

struct FileSnapshot {
    bytes: Option<Vec<u8>>,
    info: ConfigFileInfo,
}

struct MaterializedDraft {
    bytes: Vec<u8>,
    file_json: Value,
    report: ConfigValidationReport,
}

pub async fn editor_response(state: &AdminState) -> Result<ConfigEditorResponse, SettingsError> {
    let storage = config_storage(state)?;
    let snapshot = file_snapshot_for_state(state)?;
    let raw_toml = snapshot_text(&snapshot)?;
    let mut file_config = partial_file_json(raw_toml)?;
    redact_config_secrets(&mut file_config);

    let effective = effective_config_from_state(state);
    let mut effective_config = serde_json::to_value(&effective)?;
    redact_config_secrets(&mut effective_config);
    let mut default_config = serde_json::to_value(Config::default())?;
    redact_config_secrets(&mut default_config);

    let draft_state = get_unexpired_draft(storage, &*state.clock).await?;
    let mut draft = draft_state.draft;
    if let Some(value) = &mut draft {
        redact_config_secrets(value);
    }
    let overrides = override_provenance(&effective_config, &state.startup_config_overrides);

    Ok(ConfigEditorResponse {
        schema: serde_json::to_value(Config::json_schema())?,
        default_config,
        file_config,
        effective_config,
        draft,
        revision: draft_state.revision,
        last_validated_revision: draft_state.last_validated_revision,
        last_validation: draft_state.last_validation,
        saved_at_unix_secs: draft_state.saved_at_unix_secs,
        file: snapshot.info,
        overrides,
    })
}

pub async fn put_draft(
    storage: &dyn Storage,
    request: PutConfigDraftRequest,
    saved_at_unix_secs: u64,
) -> Result<PutConfigDraftResponse, SettingsError> {
    let current = storage.get_config_draft().await?;
    if current.revision != request.expected_revision {
        return Err(SettingsError::StaleDraftRevision {
            current: current.revision,
        });
    }
    let mut draft = request.draft;
    normalize_unset(&mut draft);
    redact_config_secrets(&mut draft);
    let state = ConfigDraftState {
        draft: Some(draft),
        revision: 0,
        last_validated_revision: None,
        last_validation: None,
        saved_at_unix_secs: Some(saved_at_unix_secs),
    };
    let revision = storage
        .put_config_draft(state, request.expected_revision)
        .await?;
    Ok(PutConfigDraftResponse {
        revision,
        saved_at_unix_secs,
    })
}

pub async fn validate_draft(
    state: &AdminState,
    request: ValidateConfigDraftRequest,
) -> Result<ConfigValidationReport, SettingsError> {
    let storage = config_storage(state)?;
    let draft_state = storage.get_config_draft().await?;
    ensure_revision(&draft_state, request.expected_revision)?;
    reject_expired_draft(storage, &draft_state, &*state.clock).await?;
    let draft = draft_state
        .draft
        .ok_or_else(|| draft_missing_report(request.expected_revision))?;
    let materialized = materialize_and_validate(
        state,
        draft,
        request.expected_revision,
        request.storage_url_replacement.as_deref(),
        request.storage_listener_url_replacement.as_deref(),
        request.antigravity_client_secret_replacement.as_deref(),
    )?;
    let report = materialized.report;
    let valid = report_is_valid(&report);
    let validation = serde_json::to_value(&report)?;
    storage
        .set_config_validation(request.expected_revision, valid, validation)
        .await?;
    Ok(report)
}

/// A config file that [`write_config_file`] has atomically replaced. The
/// validated draft is not cleared and no history is recorded until
/// [`WrittenConfigFile::finish`] runs.
pub struct WrittenConfigFile {
    storage: Arc<dyn Storage>,
    expected_revision: u64,
    fingerprint: String,
    redacted_config: Value,
}

impl WrittenConfigFile {
    /// Clears the saved draft and records config history. Failures here are
    /// logged only: the file on disk is already the new configuration.
    pub async fn finish(self, saved_at_unix_secs: u64) -> SaveConfigFileResponse {
        let revision = match self
            .storage
            .put_config_draft(ConfigDraftState::default(), self.expected_revision)
            .await
        {
            Ok(revision) => {
                if let Err(error) = self
                    .storage
                    .append_config_history(revision, saved_at_unix_secs, &self.redacted_config)
                    .await
                {
                    tracing::error!(
                        %error,
                        revision,
                        "config file was saved but its version could not be recorded in the history"
                    );
                }
                revision
            }
            Err(error) => {
                tracing::error!(
                    %error,
                    revision = self.expected_revision,
                    "config file was saved but the validated draft could not be cleared"
                );
                self.expected_revision
            }
        };

        SaveConfigFileResponse {
            revision,
            saved_at_unix_secs,
            fingerprint: self.fingerprint,
        }
    }
}

pub async fn write_config_file(
    state: &AdminState,
    request: SaveConfigFileRequest,
) -> Result<WrittenConfigFile, SettingsError> {
    let storage = state
        .storage
        .clone()
        .ok_or(SettingsError::StorageUnavailable)?;
    let draft_state = storage.get_config_draft().await?;
    ensure_revision(&draft_state, request.expected_revision)?;
    if state.startup_config_overrides.split_mode_read_only_config {
        let snapshot = file_snapshot_for_state(state)?;
        return Err(SettingsError::FileNotWritable(
            snapshot
                .info
                .reason
                .unwrap_or_else(|| "atomic replacement is unavailable".to_owned()),
        ));
    }
    reject_expired_draft(storage.as_ref(), &draft_state, &*state.clock).await?;
    if draft_state.last_validated_revision != Some(request.expected_revision) {
        return Err(SettingsError::DraftNotValidated);
    }
    let draft = draft_state
        .draft
        .ok_or_else(|| draft_missing_report(request.expected_revision))?;
    let path = state
        .config_path
        .as_deref()
        .ok_or(SettingsError::ConfigPathMissing)?;
    let before = file_snapshot_for_state(state)?;
    ensure_expected_fingerprint(&before.info, request.expected_fingerprint.as_deref())?;
    if before.info.mode != ConfigFileMode::Writable {
        return Err(SettingsError::FileNotWritable(
            before
                .info
                .reason
                .unwrap_or_else(|| "atomic replacement is unavailable".to_owned()),
        ));
    }

    let mut materialized = materialize_and_validate(
        state,
        draft,
        request.expected_revision,
        request.storage_url_replacement.as_deref(),
        request.storage_listener_url_replacement.as_deref(),
        request.antigravity_client_secret_replacement.as_deref(),
    )?;
    if !report_is_valid(&materialized.report) {
        return Err(SettingsError::Validation(Box::new(materialized.report)));
    }
    let before_file = partial_file_json(snapshot_text(&before)?)?;
    if let Some(field) = changed_deployment_field(&before_file, &materialized.file_json) {
        return Err(SettingsError::DeploymentOwned(field));
    }

    let fingerprint = fingerprint_bytes(&materialized.bytes);
    atomic_replace(
        path,
        &materialized.bytes,
        request.expected_fingerprint.as_deref(),
    )?;
    redact_config_secrets(&mut materialized.file_json);
    hide_url_credentials(&mut materialized.file_json, "");

    Ok(WrittenConfigFile {
        storage,
        expected_revision: request.expected_revision,
        fingerprint,
        redacted_config: materialized.file_json,
    })
}

pub async fn download_config_draft(
    state: &AdminState,
    request: DownloadConfigDraftRequest,
) -> Result<Vec<u8>, SettingsError> {
    let storage = config_storage(state)?;
    let draft_state = get_unexpired_draft(storage, &*state.clock).await?;
    ensure_revision(&draft_state, request.expected_revision)?;
    if !draft_was_validated_for_download(&draft_state, request.expected_revision) {
        return Err(SettingsError::DraftNotValidated);
    }
    let draft = draft_state
        .draft
        .ok_or_else(|| draft_missing_report(request.expected_revision))?;
    let materialized = materialize_and_validate(
        state,
        draft,
        request.expected_revision,
        request.storage_url_replacement.as_deref(),
        request.storage_listener_url_replacement.as_deref(),
        request.antigravity_client_secret_replacement.as_deref(),
    )?;
    if !materialized.report.file.valid {
        return Err(SettingsError::Validation(Box::new(materialized.report)));
    }
    Ok(materialized.bytes)
}

pub async fn list_history(
    storage: &dyn Storage,
    limit: usize,
) -> Result<ConfigHistoryResponse, SettingsError> {
    let entries = storage
        .list_config_history(limit.min(100))
        .await?
        .into_iter()
        .map(history_item)
        .collect();
    Ok(ConfigHistoryResponse { entries })
}

pub async fn config_version(
    storage: &dyn Storage,
    revision: u64,
) -> Result<ConfigVersionResponse, SettingsError> {
    let version = storage
        .get_config_version(revision)
        .await?
        .ok_or(SettingsError::VersionNotFound)?;
    Ok(ConfigVersionResponse {
        revision: version.revision,
        saved_at_unix_secs: version.applied_at_unix_secs,
        config: version.config.ok_or(SettingsError::VersionWithoutConfig)?,
    })
}

fn config_storage(state: &AdminState) -> Result<&dyn Storage, SettingsError> {
    state
        .storage
        .as_deref()
        .ok_or(SettingsError::StorageUnavailable)
}

async fn get_unexpired_draft(
    storage: &dyn Storage,
    clock: &dyn cc_lb_clock::Clock,
) -> Result<ConfigDraftState, SettingsError> {
    let state = storage.get_config_draft().await?;
    if invalid_draft_expired(&state, cc_lb_clock::unix_secs(clock.now())) {
        // Preserve the CAS revision so the next PUT can replace the expired row.
        return Ok(ConfigDraftState {
            revision: state.revision,
            ..Default::default()
        });
    }
    Ok(state)
}

async fn reject_expired_draft(
    storage: &dyn Storage,
    draft: &ConfigDraftState,
    clock: &dyn cc_lb_clock::Clock,
) -> Result<(), SettingsError> {
    if invalid_draft_expired(draft, cc_lb_clock::unix_secs(clock.now())) {
        let current = storage
            .put_config_draft(ConfigDraftState::default(), draft.revision)
            .await?;
        return Err(SettingsError::StaleDraftRevision { current });
    }
    Ok(())
}

fn invalid_draft_expired(state: &ConfigDraftState, now_unix_secs: u64) -> bool {
    state.draft.is_some()
        && state
            .saved_at_unix_secs
            .is_some_and(|saved_at| now_unix_secs.saturating_sub(saved_at) > INVALID_DRAFT_TTL_SECS)
        && state
            .last_validation
            .as_ref()
            .is_some_and(|validation| !stored_validation_is_valid(validation))
}

fn stored_validation_is_valid(validation: &Value) -> bool {
    serde_json::from_value::<ConfigValidationReport>(validation.clone())
        .is_ok_and(|report| report_is_valid(&report))
}

fn ensure_revision(state: &ConfigDraftState, expected: u64) -> Result<(), SettingsError> {
    if state.revision == expected {
        Ok(())
    } else {
        Err(SettingsError::StaleDraftRevision {
            current: state.revision,
        })
    }
}

fn draft_was_validated_for_download(state: &ConfigDraftState, revision: u64) -> bool {
    state.last_validated_revision == Some(revision)
        || state.last_validation.as_ref().is_some_and(|validation| {
            validation.get("revision").and_then(Value::as_u64) == Some(revision)
                && validation
                    .get("file")
                    .and_then(|file| file.get("valid"))
                    .and_then(Value::as_bool)
                    == Some(true)
        })
}
fn materialize_and_validate(
    state: &AdminState,
    mut draft: Value,
    revision: u64,
    storage_url_replacement: Option<&str>,
    storage_listener_url_replacement: Option<&str>,
    antigravity_client_secret_replacement: Option<&str>,
) -> Result<MaterializedDraft, SettingsError> {
    normalize_unset(&mut draft);
    let snapshot = file_snapshot_for_state(state)?;
    let current_file = partial_file_json(snapshot_text(&snapshot)?)?;
    let mut issues = Vec::new();
    collect_hidden_url_issues(&draft, "", &mut issues);
    if let Err(issue) = restore_config_secrets(
        &mut draft,
        &current_file,
        storage_url_replacement,
        storage_listener_url_replacement,
        antigravity_client_secret_replacement,
    ) {
        issues.push(issue);
    }
    if !issues.is_empty() {
        let report = ConfigValidationReport {
            revision,
            file: ConfigValidationResult {
                valid: false,
                issues,
            },
            effective: ConfigValidationResult {
                valid: false,
                issues: Vec::new(),
            },
            filesystem: validation_filesystem_capability_issues(state, &snapshot.info),
            overrides: Vec::new(),
        };
        return Ok(MaterializedDraft {
            bytes: Vec::new(),
            file_json: json!({}),
            report,
        });
    }

    let draft_recurring_job_issues = unknown_recurring_job_issues(&draft);
    let toml = Config::partial_json_toml(draft)?;
    let file_json = partial_file_json(Some(&toml))?;
    let overrides = override_provenance_from_state(state);
    let mut file_validation = validate_file_config(&toml, &overrides);
    normalize_unknown_recurring_job_issues(&mut file_validation, &draft_recurring_job_issues);
    let (mut effective_validation, effective_config) =
        validate_effective_config(&toml, &state.startup_config_overrides);
    normalize_unknown_recurring_job_issues(&mut effective_validation, &draft_recurring_job_issues);
    let mut filesystem = validation_filesystem_capability_issues(state, &snapshot.info);
    if let Some(config) = effective_config.as_ref() {
        filesystem.extend(config_filesystem_issues(
            config,
            state.startup_config_overrides.split_mode_read_only_config,
        ));
    }
    let report = ConfigValidationReport {
        revision,
        file: file_validation,
        effective: effective_validation,
        filesystem,
        overrides: override_dependency_issues(&overrides),
    };
    Ok(MaterializedDraft {
        bytes: toml.into_bytes(),
        file_json,
        report,
    })
}

fn validate_file_config(toml: &str, overrides: &[ConfigOverrideInfo]) -> ConfigValidationResult {
    match Config::from_stored_toml(toml) {
        Ok(mut config) => {
            let env_supplied_listener_url = matches!(
                &config.storage,
                StorageConfig::Postgres { pool, .. }
                    if pool.pgbouncer_transaction_pooling && pool.listener_url.is_none()
            ) && overrides
                .iter()
                .any(|source| source.path == "storage.pool.listener_url");
            if env_supplied_listener_url
                && let StorageConfig::Postgres { pool, .. } = &mut config.storage
            {
                // Satisfy the cross-field presence rule while still running all other file checks.
                pool.listener_url = Some("postgres://env-override.invalid/cc_lb".to_owned());
            }
            let mut result = validate_editor_config(&config);
            // cc-lb never uses a file value that an override replaces.
            for issue in &mut result.issues {
                if overrides.iter().any(|source| source.path == issue.path) {
                    issue.severity = ConfigValidationSeverity::Warning;
                }
            }
            result.valid = !has_errors(&result.issues);
            if env_supplied_listener_url {
                result.issues.push(warning_issue(
                    "storage.pool.listener_url",
                    "env_supplied_required_value",
                    "storage.pool.listener_url is supplied by an active override and is not stored in the file",
                ));
            }
            result
        }
        Err(error) => {
            let mut issues = config_error_issues(error);
            for issue in &mut issues {
                if issue.code == "missing_field"
                    && overrides.iter().any(|source| source.path == issue.path)
                {
                    issue.code = "env_supplied_required_value".to_owned();
                    issue.message = format!(
                        "{} is supplied by an active override and is not stored in the file",
                        issue.path
                    );
                    issue.severity = ConfigValidationSeverity::Warning;
                }
            }
            ConfigValidationResult {
                valid: !has_errors(&issues),
                issues,
            }
        }
    }
}

fn validate_effective_config(
    toml: &str,
    startup: &StartupConfigOverrides,
) -> (ConfigValidationResult, Option<Config>) {
    match Config::from_stored_toml_with_env(toml) {
        Ok(mut config) => {
            apply_startup_overrides(&mut config, startup);
            let mut result = validate_editor_config(&config);
            // Split processes may reuse an address: each binds only its own.
            if !startup.split_mode_read_only_config
                && let Some(issue) = shared_address_issue(&config)
            {
                result.issues.push(issue);
                result.valid = false;
            }
            let keep = result.valid.then_some(config);
            (result, keep)
        }
        Err(error) => (
            ConfigValidationResult {
                valid: false,
                issues: config_error_issues(error),
            },
            None,
        ),
    }
}

fn unknown_recurring_job_issues(draft: &Value) -> Vec<ConfigValidationIssue> {
    let Some(jobs) = draft
        .get("scheduler")
        .and_then(|scheduler| scheduler.get("recurring_jobs"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let defaults = Config::default();
    jobs.keys()
        .filter(|job| !defaults.scheduler.recurring_jobs.contains_key(*job))
        .map(|job| {
            error_issue(
                format!("scheduler.recurring_jobs.{job}"),
                "unknown_recurring_job",
                format!("unknown recurring scheduler job `{job}`"),
            )
        })
        .collect()
}

fn normalize_unknown_recurring_job_issues(
    validation: &mut ConfigValidationResult,
    unknown_issues: &[ConfigValidationIssue],
) {
    if unknown_issues.is_empty() {
        return;
    }
    validation.issues.retain(|issue| {
        issue.code == "unknown_recurring_job"
            || !issue.message.contains("unknown scheduler recurring job")
    });
    for unknown_issue in unknown_issues {
        if !validation
            .issues
            .iter()
            .any(|issue| issue.path == unknown_issue.path && issue.code == unknown_issue.code)
        {
            validation.issues.push(unknown_issue.clone());
        }
    }
    validation.valid = false;
}

fn validate_editor_config(config: &Config) -> ConfigValidationResult {
    let mut issues = config
        .validate_without_filesystem()
        .err()
        .map(config_error_issues)
        .unwrap_or_default();
    issues.extend(log_filter_issue(&config.observability.tracing_level));
    let known_jobs = Config::default().scheduler.recurring_jobs;
    for job in config.scheduler.recurring_jobs.keys() {
        if !known_jobs.contains_key(job) {
            issues.push(error_issue(
                format!("scheduler.recurring_jobs.{job}"),
                "unknown_recurring_job",
                format!("unknown recurring scheduler job `{job}`"),
            ));
        }
    }
    ConfigValidationResult {
        valid: !has_errors(&issues),
        issues,
    }
}

fn has_errors(issues: &[ConfigValidationIssue]) -> bool {
    issues
        .iter()
        .any(|issue| issue.severity == ConfigValidationSeverity::Error)
}

/// Startup reads the configured filter only without a usable `RUST_LOG`, and
/// stops when it cannot parse it.
fn log_filter_issue(filter: &str) -> Option<ConfigValidationIssue> {
    if EnvFilter::try_from_default_env().is_ok() {
        return None;
    }
    EnvFilter::try_new(filter).err().map(|error| {
        error_issue(
            "observability.tracing_level",
            "invalid_log_filter",
            error.to_string(),
        )
    })
}

/// One process cannot bind an address twice. Port 0 is another port each time.
fn shared_address_issue(config: &Config) -> Option<ConfigValidationIssue> {
    let listener = &config.listener;
    [
        (
            listener.metrics_addr,
            listener.proxy_addr,
            "listener.metrics_addr",
            "proxy",
        ),
        (
            listener.metrics_addr,
            listener.admin_addr,
            "listener.metrics_addr",
            "admin",
        ),
        (
            listener.proxy_addr,
            listener.admin_addr,
            "listener.proxy_addr",
            "admin",
        ),
    ]
    .into_iter()
    .find(|(addr, other, ..)| addr == other && addr.port() != 0)
    .map(|(addr, _, field, other)| {
        error_issue(
            field,
            "address_in_use",
            format!("{addr} is already the {other} address"),
        )
    })
}

fn config_error_issues(error: ConfigError) -> Vec<ConfigValidationIssue> {
    match error {
        ConfigError::Figment(error) => (*error)
            .into_iter()
            .map(|error| {
                let mut path = error.path.join(".");
                let code = match &error.kind {
                    figment::error::Kind::MissingField(field) => {
                        if !path.is_empty() {
                            path.push('.');
                        }
                        path.push_str(field);
                        "missing_field"
                    }
                    figment::error::Kind::UnknownField(field, _) => {
                        if !path.is_empty() {
                            path.push('.');
                        }
                        path.push_str(field);
                        "unknown_field"
                    }
                    figment::error::Kind::InvalidType(_, _) => "invalid_type",
                    figment::error::Kind::InvalidValue(_, _) => "invalid_value",
                    figment::error::Kind::UnknownVariant(_, _) => "unknown_variant",
                    _ => "invalid_config",
                };
                error_issue(path, code, error.kind.to_string())
            })
            .collect(),
        ConfigError::Validation(error) => {
            vec![error_issue(error.field, "validation_failed", error.message)]
        }
        ConfigError::InvalidPostgresUrl { message } => {
            vec![error_issue("storage.url", "invalid_url", message)]
        }
        ConfigError::InvalidAdminAuthProvidersEnv { message, .. } => vec![error_issue(
            "admin.auth.providers",
            "invalid_override",
            message,
        )],
        ConfigError::StatementTimeoutExceedsRequestTimeout { statement, request } => {
            vec![error_issue(
                "storage.pool.statement_timeout_secs",
                "cross_field_validation",
                format!(
                    "postgres statement timeout {statement}s must be less than request timeout {request}s"
                ),
            )]
        }
        ConfigError::TomlParse(error) => vec![error_issue("", "invalid_toml", error.to_string())],
        ConfigError::TomlSerialize(error) => {
            vec![error_issue("", "invalid_toml_value", error.to_string())]
        }
    }
}

fn error_issue(
    path: impl Into<String>,
    code: impl Into<String>,
    message: impl Into<String>,
) -> ConfigValidationIssue {
    ConfigValidationIssue {
        path: path.into(),
        code: code.into(),
        message: message.into(),
        severity: ConfigValidationSeverity::Error,
    }
}

fn warning_issue(
    path: impl Into<String>,
    code: impl Into<String>,
    message: impl Into<String>,
) -> ConfigValidationIssue {
    ConfigValidationIssue {
        path: path.into(),
        code: code.into(),
        message: message.into(),
        severity: ConfigValidationSeverity::Warning,
    }
}

fn report_is_valid(report: &ConfigValidationReport) -> bool {
    report.file.valid && report.effective.valid && !has_errors(&report.filesystem)
}

fn draft_missing_report(revision: u64) -> SettingsError {
    SettingsError::Validation(Box::new(ConfigValidationReport {
        revision,
        file: ConfigValidationResult {
            valid: false,
            issues: vec![error_issue(
                "",
                "draft_missing",
                "no configuration draft exists",
            )],
        },
        effective: ConfigValidationResult {
            valid: false,
            issues: Vec::new(),
        },
        filesystem: Vec::new(),
        overrides: Vec::new(),
    }))
}

fn partial_file_json(raw_toml: Option<&str>) -> Result<Value, SettingsError> {
    match raw_toml {
        Some(raw) if !raw.trim().is_empty() => Ok(Config::partial_toml_json(raw)?),
        _ => Ok(json!({})),
    }
}

fn snapshot_text(snapshot: &FileSnapshot) -> Result<Option<&str>, SettingsError> {
    snapshot
        .bytes
        .as_deref()
        .map(|bytes| {
            std::str::from_utf8(bytes).map_err(|error| {
                SettingsError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
            })
        })
        .transpose()
}

fn normalize_unset(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|_, child| !child.is_null());
            for child in object.values_mut() {
                normalize_unset(child);
            }
        }
        Value::Array(values) => {
            values.retain(|child| !child.is_null());
            for child in values {
                normalize_unset(child);
            }
        }
        _ => {}
    }
}

fn storage_url_mut(value: &mut Value) -> Option<&mut Value> {
    value
        .as_object_mut()?
        .get_mut("storage")?
        .as_object_mut()?
        .get_mut("url")
}

fn storage_url(value: &Value) -> Option<&str> {
    value
        .as_object()?
        .get("storage")?
        .as_object()?
        .get("url")?
        .as_str()
}

fn storage_listener_url_mut(value: &mut Value) -> Option<&mut Value> {
    value
        .as_object_mut()?
        .get_mut("storage")?
        .as_object_mut()?
        .get_mut("pool")?
        .as_object_mut()?
        .get_mut("listener_url")
}

fn storage_listener_url(value: &Value) -> Option<&str> {
    value
        .as_object()?
        .get("storage")?
        .as_object()?
        .get("pool")?
        .as_object()?
        .get("listener_url")?
        .as_str()
}

fn redact_config_secrets(value: &mut Value) {
    if let Some(url) = storage_url_mut(value)
        && !url.is_null()
    {
        *url = Value::String(STORAGE_URL_REDACTION_SENTINEL.to_owned());
    }
    if let Some(listener_url) = storage_listener_url_mut(value)
        && !listener_url.is_null()
    {
        *listener_url = Value::String(STORAGE_URL_REDACTION_SENTINEL.to_owned());
    }
    if let Some(secret) = value.pointer_mut(ANTIGRAVITY_CLIENT_SECRET_POINTER)
        && !secret.is_null()
        && !matches!(secret.as_str(), Some("" | STORAGE_URL_REDACTION_SENTINEL))
    {
        *secret = Value::String(STORAGE_URL_REDACTION_SENTINEL.to_owned());
    }
}

/// Replaces every value a credential may stand in as part of a URL. `key` is
/// the name `value` or the list around it has.
fn hide_url_credentials(value: &mut Value, key: &str) {
    match value {
        Value::String(text) if may_hold_url_credential(key, text) => {
            *text = HIDDEN_URL_MARKER.to_owned();
        }
        Value::Array(items) => {
            for item in items {
                hide_url_credentials(item, key);
            }
        }
        Value::Object(fields) => {
            // A name cannot be marked, so its whole object goes.
            if fields.keys().any(|name| may_hold_url_credential("", name)) {
                *value = Value::String(HIDDEN_URL_MARKER.to_owned());
                return;
            }
            for (name, field) in fields {
                hide_url_credentials(field, name);
            }
        }
        _ => {}
    }
}

/// Whether `text` is or contains a URL with user info, a query or a fragment.
fn may_hold_url_credential(key: &str, text: &str) -> bool {
    const PARTS: [char; 3] = ['@', '?', '#'];
    if text == cc_lb_oauth_protocol::ANTIGRAVITY_OAUTH_USERINFO_URL {
        return false;
    }
    let exposes = |url: &url::Url| {
        !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
    };
    // An opaque one such as `repo:owner/name:ref` is an identifier, no address.
    let parsed = url::Url::parse(text)
        .ok()
        .filter(|url| !url.cannot_be_a_base());
    if parsed.as_ref().is_some_and(exposes) {
        return true;
    }
    // Text around a URL, or one too malformed to parse: any such part counts.
    let own_scheme = usize::from(parsed.is_some());
    if text
        .match_indices("://")
        .skip(own_scheme)
        .any(|(at, _)| text[at..].contains(PARTS))
    {
        return true;
    }
    // The OTLP exporter also takes an address without a scheme.
    parsed.is_none()
        && ["url", "uri", "endpoint", "origin"]
            .iter()
            .any(|suffix| key.ends_with(suffix))
        && text.contains(PARTS)
}

/// A hidden URL cannot be read back, so it has to be entered again.
fn collect_hidden_url_issues(value: &Value, path: &str, issues: &mut Vec<ConfigValidationIssue>) {
    match value {
        Value::String(text) if text.contains(HIDDEN_URL_MARKER) => issues.push(error_issue(
            path,
            "secret_source_missing",
            "the saved version does not contain this value; enter it again",
        )),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_hidden_url_issues(item, &format!("{path}[{index}]"), issues);
            }
        }
        Value::Object(fields) => {
            for (name, field) in fields {
                let separator = if path.is_empty() { "" } else { "." };
                collect_hidden_url_issues(field, &format!("{path}{separator}{name}"), issues);
            }
        }
        _ => {}
    }
}

fn restore_config_secrets(
    draft: &mut Value,
    current_file: &Value,
    replacement: Option<&str>,
    listener_replacement: Option<&str>,
    antigravity_replacement: Option<&str>,
) -> Result<(), ConfigValidationIssue> {
    if let Some(replacement) = replacement
        && let Some(storage) = draft
            .as_object_mut()
            .and_then(|draft| draft.get_mut("storage"))
            .and_then(Value::as_object_mut)
    {
        storage.insert("url".to_owned(), Value::String(replacement.to_owned()));
    } else if let Some(url) = storage_url_mut(draft)
        && url.as_str() == Some(STORAGE_URL_REDACTION_SENTINEL)
    {
        let Some(original) = storage_url(current_file) else {
            return Err(error_issue(
                "storage.url",
                "secret_source_missing",
                "storage.url is marked unchanged, but the current file has no value to restore",
            ));
        };
        *url = Value::String(original.to_owned());
    }

    if let Some(replacement) = listener_replacement
        && let Some(storage) = draft
            .as_object_mut()
            .and_then(|draft| draft.get_mut("storage"))
            .and_then(Value::as_object_mut)
    {
        let pool = storage
            .entry("pool".to_owned())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Some(pool) = pool.as_object_mut() {
            pool.insert(
                "listener_url".to_owned(),
                Value::String(replacement.to_owned()),
            );
        }
    } else if let Some(listener_url) = storage_listener_url_mut(draft)
        && listener_url.as_str() == Some(STORAGE_URL_REDACTION_SENTINEL)
    {
        let Some(original) = storage_listener_url(current_file) else {
            return Err(error_issue(
                "storage.pool.listener_url",
                "secret_source_missing",
                "storage.pool.listener_url is marked unchanged, but the current file has no value to restore",
            ));
        };
        *listener_url = Value::String(original.to_owned());
    }

    if let Some(replacement) = antigravity_replacement {
        if let Some(antigravity) = config_child(draft, "oauth")
            .and_then(|oauth| config_child(oauth, "antigravity"))
            .and_then(Value::as_object_mut)
        {
            antigravity.insert(
                "client_secret".to_owned(),
                Value::String(replacement.to_owned()),
            );
        }
    } else if let Some(secret) = draft.pointer_mut(ANTIGRAVITY_CLIENT_SECRET_POINTER)
        && secret.as_str() == Some(STORAGE_URL_REDACTION_SENTINEL)
    {
        let Some(original) = current_file
            .pointer(ANTIGRAVITY_CLIENT_SECRET_POINTER)
            .and_then(Value::as_str)
        else {
            return Err(error_issue(
                "oauth.antigravity.client_secret",
                "secret_source_missing",
                "oauth.antigravity.client_secret is marked unchanged, but the current file has no value to restore",
            ));
        };
        *secret = Value::String(original.to_owned());
    }

    Ok(())
}

fn config_child<'a>(parent: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    Some(
        parent
            .as_object_mut()?
            .entry(key)
            .or_insert_with(|| Value::Object(serde_json::Map::new())),
    )
}

fn effective_config_from_state(state: &AdminState) -> Config {
    let mut effective = (*state.config).clone();
    apply_startup_overrides(&mut effective, &state.startup_config_overrides);
    effective
}

fn override_provenance(
    effective_config: &Value,
    startup: &StartupConfigOverrides,
) -> Vec<ConfigOverrideInfo> {
    let mut overrides = Config::environment_overrides()
        .into_iter()
        .map(|source| generic_override(source, effective_config))
        .collect::<Vec<_>>();
    if std::env::var_os(ADMIN_AUTH_PROVIDERS_JSON_ENV).is_some() {
        overrides.push(ConfigOverrideInfo {
            path: "admin.auth.providers".to_owned(),
            source: "special_env".to_owned(),
            name: ADMIN_AUTH_PROVIDERS_JSON_ENV.to_owned(),
            sensitive: false,
            effective_value: value_at_path(effective_config, "admin.auth.providers").cloned(),
        });
    }
    if special_env_runtime_data_dir().is_some() {
        overrides.push(ConfigOverrideInfo {
            path: "runtime.data_dir".to_owned(),
            source: "special_env".to_owned(),
            name: DATA_DIR_ENV.to_owned(),
            sensitive: false,
            effective_value: value_at_path(effective_config, "runtime.data_dir").cloned(),
        });
    } else if startup.runtime_data_dir.is_some() {
        overrides.push(ConfigOverrideInfo {
            path: "runtime.data_dir".to_owned(),
            source: "cli".to_owned(),
            name: "--data-dir".to_owned(),
            sensitive: false,
            effective_value: value_at_path(effective_config, "runtime.data_dir").cloned(),
        });
    }
    overrides.sort_by(|left, right| left.path.cmp(&right.path).then(left.name.cmp(&right.name)));
    overrides.dedup_by(|left, right| left.path == right.path && left.name == right.name);
    overrides
}

fn override_provenance_from_state(state: &AdminState) -> Vec<ConfigOverrideInfo> {
    let mut effective =
        serde_json::to_value(effective_config_from_state(state)).unwrap_or(Value::Null);
    redact_config_secrets(&mut effective);
    override_provenance(&effective, &state.startup_config_overrides)
}

fn generic_override(source: ConfigEnvOverride, effective_config: &Value) -> ConfigOverrideInfo {
    ConfigOverrideInfo {
        effective_value: (!source.sensitive)
            .then(|| value_at_path(effective_config, &source.path).cloned())
            .flatten(),
        path: source.path,
        source: "env".to_owned(),
        name: source.name,
        sensitive: source.sensitive,
    }
}

fn value_at_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(value, |value, segment| {
        value
            .as_object()?
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(segment))
            .map(|(_, value)| value)
    })
}

fn override_dependency_issues(overrides: &[ConfigOverrideInfo]) -> Vec<ConfigValidationIssue> {
    overrides
        .iter()
        .map(|source| {
            warning_issue(
                source.path.clone(),
                "active_override",
                format!(
                    "effective value is supplied by {} {} and is not controlled by this file",
                    source.source, source.name
                ),
            )
        })
        .collect()
}

fn apply_startup_overrides(config: &mut Config, startup: &StartupConfigOverrides) {
    if let Some(data_dir) = &startup.runtime_data_dir {
        config.runtime.data_dir = Some(data_dir.clone());
    }
    if let Some(data_dir) = special_env_runtime_data_dir() {
        config.runtime.data_dir = Some(data_dir);
    }
}

fn special_env_runtime_data_dir() -> Option<PathBuf> {
    std::env::var(DATA_DIR_ENV).ok().map(PathBuf::from)
}

fn validation_filesystem_capability_issues(
    state: &AdminState,
    info: &ConfigFileInfo,
) -> Vec<ConfigValidationIssue> {
    if state.startup_config_overrides.split_mode_read_only_config {
        Vec::new()
    } else {
        filesystem_capability_issues(info)
    }
}

fn filesystem_capability_issues(info: &ConfigFileInfo) -> Vec<ConfigValidationIssue> {
    if info.mode == ConfigFileMode::Writable {
        Vec::new()
    } else {
        vec![error_issue(
            "$file",
            "config_file_not_writable",
            info.reason
                .clone()
                .unwrap_or_else(|| "config file cannot be atomically replaced".to_owned()),
        )]
    }
}

fn config_filesystem_issues(config: &Config, split_mode: bool) -> Vec<ConfigValidationIssue> {
    let mut issues = Vec::new();
    if let Some(data_dir) = config.runtime.data_dir.as_deref() {
        check_data_dir(&mut issues, data_dir, split_mode);
    }
    if let Some(tls) = &config.listener.tls {
        check_required_file(
            &mut issues,
            "listener.tls.cert_path",
            tls.cert_path.as_deref(),
        );
        check_required_file(
            &mut issues,
            "listener.tls.key_path",
            tls.key_path.as_deref(),
        );
    }
    if let StorageConfig::Sqlite { path } = &config.storage
        && !(path == Path::new(DEFAULT_SQLITE_PATH) && !path.exists())
    {
        check_writable_file_path(&mut issues, "storage.path", path);
    }
    issues
}

/// Startup creates the data directory and its parents.
fn check_data_dir(issues: &mut Vec<ConfigValidationIssue>, data_dir: &Path, split_mode: bool) {
    const FIELD: &str = "runtime.data_dir";
    if data_dir.as_os_str().is_empty() {
        issues.push(error_issue(
            FIELD,
            "missing_path",
            "required path is not configured",
        ));
        return;
    }
    // The proxy of a split deployment has a filesystem of its own.
    if split_mode {
        return;
    }
    if let Some(existing) = data_dir.ancestors().find(|path| path.exists())
        && !existing.is_dir()
    {
        issues.push(error_issue(
            FIELD,
            "not_a_directory",
            format!("not a directory: {}", existing.display()),
        ));
    }
}

fn check_required_file(issues: &mut Vec<ConfigValidationIssue>, field: &str, path: Option<&Path>) {
    let Some(path) = path else {
        issues.push(error_issue(
            field,
            "missing_path",
            "required path is not configured",
        ));
        return;
    };
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => issues.push(error_issue(
            field,
            "not_a_file",
            format!("not a file: {}", path.display()),
        )),
        Err(error) => issues.push(error_issue(
            field,
            "file_missing",
            format!("cannot access {}: {error}", path.display()),
        )),
    }
}

fn check_writable_file_path(issues: &mut Vec<ConfigValidationIssue>, field: &str, path: &Path) {
    if path.exists() {
        match fs::metadata(path) {
            Ok(metadata) if !metadata.is_file() => issues.push(error_issue(
                field,
                "not_a_file",
                format!("not a file: {}", path.display()),
            )),
            Ok(metadata) if metadata.permissions().readonly() => issues.push(error_issue(
                field,
                "read_only",
                format!("file is not writable: {}", path.display()),
            )),
            Err(error) => issues.push(error_issue(
                field,
                "filesystem_error",
                format!("cannot inspect {}: {error}", path.display()),
            )),
            _ => {}
        }
    }
    let parent = parent_directory(path);
    match fs::metadata(parent) {
        Ok(metadata) if !metadata.is_dir() => issues.push(error_issue(
            field,
            "parent_not_directory",
            format!("parent path is not a directory: {}", parent.display()),
        )),
        Ok(metadata) if metadata.permissions().readonly() => issues.push(error_issue(
            field,
            "parent_read_only",
            format!("parent directory is not writable: {}", parent.display()),
        )),
        Err(error) => issues.push(error_issue(
            field,
            "parent_missing",
            format!(
                "cannot access parent directory {}: {error}",
                parent.display()
            ),
        )),
        _ => {}
    }
}

fn file_snapshot_for_state(state: &AdminState) -> Result<FileSnapshot, SettingsError> {
    file_snapshot(
        state.config_path.as_deref(),
        state.startup_config_overrides.split_mode_read_only_config,
    )
}

fn file_snapshot(
    path: Option<&Path>,
    split_read_only: bool,
) -> Result<FileSnapshot, SettingsError> {
    file_snapshot_with_probe(path, split_read_only, probe_parent_write)
}

fn file_snapshot_with_probe<F>(
    path: Option<&Path>,
    split_read_only: bool,
    probe: F,
) -> Result<FileSnapshot, SettingsError>
where
    F: FnOnce(&Path) -> (ConfigFileMode, Option<String>),
{
    let split_reason = || {
        "split admin server cannot write proxy config files directly; download TOML instead"
            .to_owned()
    };
    let Some(path) = path else {
        return Ok(FileSnapshot {
            bytes: None,
            info: ConfigFileInfo {
                path: String::new(),
                exists: false,
                mode: ConfigFileMode::ReadOnly,
                reason: Some(if split_read_only {
                    split_reason()
                } else {
                    "config path is not configured".to_owned()
                }),
                fingerprint: None,
            },
        });
    };
    match fs::read(path) {
        Ok(bytes) => {
            let capability = if split_read_only {
                (ConfigFileMode::ReadOnly, Some(split_reason()))
            } else {
                let metadata = fs::metadata(path)?;
                atomic_replace_capability_with_probe(path, true, Some(&metadata), probe)
            };
            Ok(FileSnapshot {
                info: ConfigFileInfo {
                    path: path.display().to_string(),
                    exists: true,
                    mode: capability.0,
                    reason: capability.1,
                    fingerprint: Some(fingerprint_bytes(&bytes)),
                },
                bytes: Some(bytes),
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let capability = if split_read_only {
                (ConfigFileMode::ReadOnly, Some(split_reason()))
            } else {
                atomic_replace_capability_with_probe(path, false, None, probe)
            };
            Ok(FileSnapshot {
                bytes: None,
                info: ConfigFileInfo {
                    path: path.display().to_string(),
                    exists: false,
                    mode: capability.0,
                    reason: capability.1,
                    fingerprint: None,
                },
            })
        }
        Err(error) => Err(SettingsError::Io(error)),
    }
}

fn atomic_replace_capability_with_probe<F>(
    path: &Path,
    exists: bool,
    metadata: Option<&fs::Metadata>,
    probe: F,
) -> (ConfigFileMode, Option<String>)
where
    F: FnOnce(&Path) -> (ConfigFileMode, Option<String>),
{
    if exists && !metadata.is_some_and(fs::Metadata::is_file) {
        return (
            ConfigFileMode::ReadOnly,
            Some("config path is not a regular file".to_owned()),
        );
    }
    let parent = parent_directory(path);
    match fs::metadata(parent) {
        Ok(metadata) if !metadata.is_dir() => (
            ConfigFileMode::ReadOnly,
            Some("config parent path is not a directory".to_owned()),
        ),
        Ok(metadata) if metadata.permissions().readonly() => (
            ConfigFileMode::ReadOnly,
            Some("config parent directory is read-only".to_owned()),
        ),
        Ok(_) => probe(parent),
        Err(error) => (
            ConfigFileMode::ReadOnly,
            Some(format!("config parent directory is unavailable: {error}")),
        ),
    }
}

fn probe_parent_write(parent: &Path) -> (ConfigFileMode, Option<String>) {
    let probe = parent.join(format!(".cc-lb-write-probe-{}", uuid::Uuid::now_v7()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    match options.open(&probe) {
        Ok(file) => {
            drop(file);
            match fs::remove_file(&probe) {
                Ok(()) => (ConfigFileMode::Writable, None),
                Err(error) => (
                    ConfigFileMode::ReadOnly,
                    Some(format!("cannot clean up config write probe: {error}")),
                ),
            }
        }
        Err(error) => (
            ConfigFileMode::ReadOnly,
            Some(format!(
                "config parent does not support atomic replacement: {error}"
            )),
        ),
    }
}

fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn fingerprint_bytes(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn file_fingerprint(path: &Path) -> Result<Option<String>, SettingsError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(fingerprint_bytes(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(SettingsError::Io(error)),
    }
}

fn ensure_expected_fingerprint(
    info: &ConfigFileInfo,
    expected: Option<&str>,
) -> Result<(), SettingsError> {
    if info.fingerprint.as_deref() == expected {
        Ok(())
    } else {
        Err(SettingsError::FileChanged {
            current_fingerprint: info.fingerprint.clone(),
        })
    }
}

fn atomic_replace(
    path: &Path,
    bytes: &[u8],
    expected_fingerprint: Option<&str>,
) -> Result<(), SettingsError> {
    let parent = parent_directory(path);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("cc-lb.toml");
    let temp_path: PathBuf = parent.join(format!(".{name}.{}.tmp", uuid::Uuid::now_v7()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut temp = options.open(&temp_path)?;
        temp.write_all(bytes)?;
        temp.flush()?;
        if let Ok(metadata) = fs::metadata(path) {
            temp.set_permissions(metadata.permissions())?;
        }
        temp.sync_all()?;
        let current = file_fingerprint(path)?;
        if current.as_deref() != expected_fingerprint {
            return Err(SettingsError::FileChanged {
                current_fingerprint: current,
            });
        }
        fs::rename(&temp_path, path)?;
        if let Ok(parent_file) = fs::File::open(parent) {
            let _ = parent_file.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn changed_deployment_field(before: &Value, after: &Value) -> Option<&'static str> {
    // Compare file values before applying environment overrides. Treat an
    // omitted field and its explicit default alike on new/full-file saves.
    if admin_auth_source(before) != admin_auth_source(after) {
        return Some("admin.auth");
    }
    if upstream_wif_source(before) != upstream_wif_source(after) {
        return Some("upstream_wif");
    }
    let default_admin_addr = Config::default().listener.admin_addr.to_string();
    [
        ("listener.admin_addr", Some(default_admin_addr.as_str())),
        ("storage.kind", Some("sqlite")),
        ("storage.path", Some(DEFAULT_SQLITE_PATH)),
        ("storage.url", None),
        ("storage.pool.listener_url", None),
    ]
    .into_iter()
    .find_map(|(field, default)| {
        let old = value_at_path(before, field);
        let new = value_at_path(after, field);
        let explicit_default = default.is_some()
            && match (old, new) {
                (Some(value), None) | (None, Some(value)) => value.as_str() == default,
                _ => false,
            };
        (old != new && !explicit_default).then_some(field)
    })
}

fn admin_auth_source(config: &Value) -> Option<&Value> {
    value_at_path(config, "admin.auth").filter(|auth| {
        !auth.as_object().is_some_and(|fields| {
            fields.is_empty()
                || (fields.len() == 1
                    && fields
                        .get("providers")
                        .and_then(Value::as_array)
                        .is_some_and(Vec::is_empty))
        })
    })
}

fn upstream_wif_source(config: &Value) -> cc_lb_config::UpstreamWifConfig {
    value_at_path(config, "upstream_wif")
        .and_then(|v| serde_json::from_value::<cc_lb_config::UpstreamWifConfig>(v.clone()).ok())
        .unwrap_or_default()
}

fn history_item(entry: HistoryEntry) -> ConfigHistoryItem {
    ConfigHistoryItem {
        revision: entry.revision,
        saved_at_unix_secs: entry.applied_at_unix_secs,
        has_config: entry.has_config,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deployment_guard_compares_materialized_db_targets_not_pool_size() {
        let before = json!({"storage":{"kind":"postgres","url":"postgres://db/policy","pool":{"listener_url":"postgres://listener/policy","max_connections":4}}});
        let mut after = before.clone();
        after["storage"]["pool"]["max_connections"] = json!(8);
        assert_eq!(changed_deployment_field(&before, &after), None);
        after["storage"]["url"] = json!("postgres://db/other");
        assert_eq!(
            changed_deployment_field(&before, &after),
            Some("storage.url")
        );
        after["storage"]["url"] = before["storage"]["url"].clone();
        after["storage"]["pool"]["listener_url"] = json!("postgres://listener/other");
        assert_eq!(
            changed_deployment_field(&before, &after),
            Some("storage.pool.listener_url")
        );
        after["storage"]["pool"]["listener_url"] =
            before["storage"]["pool"]["listener_url"].clone();
        assert_eq!(changed_deployment_field(&before, &after), None);
        after["upstream_wif"] = json!({});
        assert_eq!(changed_deployment_field(&before, &after), None);
        after["upstream_wif"] = json!({"enabled": true});
        assert_eq!(
            changed_deployment_field(&before, &after),
            Some("upstream_wif")
        );
    }

    #[test]
    fn url_credentials_are_found_in_every_shape() {
        for (key, text, hidden) in [
            ("url", "https://token@host", true),
            ("url", "https://user:pa/ss@host", true),
            ("url", r"https:\\user:pass@host", true),
            ("url", "https://host/?key=x", true),
            ("url", "https://host/#key", true),
            ("url", "https://host/next/https://user:pass@inner", true),
            ("otlp_endpoint", "user:pass@otel:4317", true),
            ("name", "proxy=socks5://user:pass@host,other", true),
            ("url", "https://host/@scope/list.json", false),
            ("otlp_endpoint", "otel:4317", false),
            ("sub_exact", "repo:owner@1/app@2:ref:refs/heads/a#1", false),
            ("email", "ci@example.com", false),
            ("user_agent", "agent/1.0 (+https://example.com)", false),
        ] {
            assert_eq!(may_hold_url_credential(key, text), hidden, "{text}");
        }
    }

    #[test]
    fn split_read_only_file_snapshot_skips_write_probe() {
        let dir = tempfile::tempdir().expect("tempdir");
        let existing_path = dir.path().join("cc-lb.toml");
        let bytes = br#"[listener]
proxy_addr = "127.0.0.1:8080"
"#;
        fs::write(&existing_path, bytes).expect("write config");

        let existing = file_snapshot_with_probe(Some(&existing_path), true, |_| {
            panic!("write probe must not run in split read-only mode");
        })
        .expect("existing config snapshot");
        assert!(existing.info.exists);
        assert_eq!(existing.info.mode, ConfigFileMode::ReadOnly);
        assert_eq!(
            existing.info.fingerprint.as_deref(),
            Some(fingerprint_bytes(bytes).as_str())
        );
        assert_eq!(existing.bytes.as_deref(), Some(bytes.as_slice()));

        let missing_path = dir.path().join("missing.toml");
        let missing = file_snapshot_with_probe(Some(&missing_path), true, |_| {
            panic!("write probe must not run for missing config in split read-only mode");
        })
        .expect("missing config snapshot");
        assert!(!missing.info.exists);
        assert_eq!(missing.info.mode, ConfigFileMode::ReadOnly);
        assert!(missing.info.fingerprint.is_none());
        assert!(missing.bytes.is_none());

        let mut entries = fs::read_dir(dir.path())
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        entries.sort();
        assert_eq!(entries, vec!["cc-lb.toml".to_owned()]);
    }
}
