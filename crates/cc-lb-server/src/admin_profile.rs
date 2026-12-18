use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use cc_lb_admin::rbac::{AdmissionPreflight, AdmissionProfile, AdmissionProfileReplacement};
use cc_lb_clock::{ClockHandle, unix_secs};
use cc_lb_config::{Config, ConfigError};
use cc_lb_runtime_sync::storage_factory::open_existing_storage;
use cc_lb_storage_api::{RBAC_BREAK_GLASS_AUTHORITY, RbacMode, RbacSettingsRow};
use serde::Serialize;
use zeroize::Zeroizing;

use super::AdminProfileCommand;

pub async fn run_admin_profile(command: AdminProfileCommand, clock: ClockHandle) -> Result<()> {
    run(command, clock, &mut io::stdout()).await
}

async fn run(
    command: AdminProfileCommand,
    clock: ClockHandle,
    output: &mut impl Write,
) -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    match command {
        AdminProfileCommand::Show { config } => {
            let config = load_config(&config)?;
            let profile = AdmissionProfile::from_config(&config.admin.auth)?;
            let storage = open_existing_storage(&config.storage, clock, true).await?;
            let view = storage
                .rbac_request_view(RBAC_BREAK_GLASS_AUTHORITY, "")
                .await
                .map_err(|error| {
                    anyhow::anyhow!(
                        "cannot read RBAC settings from the configured database: {error}"
                    )
                })?;
            write_status(output, Some(profile.fingerprint()), &view.settings)
        }
        AdminProfileCommand::Replace {
            config,
            expected_fingerprint,
            expected_settings_etag,
            preflight_bearer_file,
            preflight_access_jwt_file,
            preflight_access_provider,
        } => {
            let config = load_config(&config)?;
            let replacement = {
                let bearer = preflight_bearer_file.is_some();
                let credential = preflight_bearer_file
                    .or(preflight_access_jwt_file)
                    .as_deref()
                    .map(read_credential)
                    .transpose()?;
                let preflight = credential.as_ref().map(|value| {
                    let value = value.trim_end_matches(['\r', '\n']);
                    if bearer {
                        AdmissionPreflight::Bearer(value)
                    } else {
                        AdmissionPreflight::AccessJwt {
                            jwt: value,
                            provider_id: preflight_access_provider.as_deref(),
                        }
                    }
                });
                AdmissionProfileReplacement::prepare(&config.admin.auth, preflight).await?
            };
            let storage = open_existing_storage(&config.storage, clock.clone(), false).await?;
            let settings = replacement
                .commit(
                    storage.as_ref(),
                    &expected_fingerprint,
                    expected_settings_etag,
                    unix_secs(clock.now()),
                )
                .await?;
            write_status(
                output,
                settings.admission_profile_fingerprint.as_deref(),
                &settings,
            )
        }
    }
}

fn load_config(path: &Path) -> Result<Config> {
    match Config::load(path) {
        Ok(config) => Ok(config),
        // Parse errors can quote values from TOML or the environment.
        Err(ConfigError::Figment(_)) => bail!(
            "cannot load config at {}: check the TOML file and CC_LB_* overrides",
            path.display(),
        ),
        Err(ConfigError::InvalidAdminAuthProvidersEnv { env, .. }) => {
            bail!("{env} must contain a valid nonempty JSON provider list")
        }
        Err(error) => Err(error.into()),
    }
}

fn read_credential(path: &Path) -> Result<Zeroizing<String>> {
    std::fs::read_to_string(path)
        .map(Zeroizing::new)
        .context("cannot read the preflight credential file as UTF-8")
}

#[derive(Serialize)]
struct ProfileStatus<'a> {
    loaded_fingerprint: Option<&'a str>,
    stored_fingerprint: Option<&'a str>,
    settings_etag: u64,
    mode: RbacMode,
}

fn write_status(
    output: &mut impl Write,
    loaded: Option<&str>,
    settings: &RbacSettingsRow,
) -> Result<()> {
    serde_json::to_writer(
        &mut *output,
        &ProfileStatus {
            loaded_fingerprint: loaded,
            stored_fingerprint: settings.admission_profile_fingerprint.as_deref(),
            settings_etag: settings.etag,
            mode: settings.mode,
        },
    )?;
    writeln!(output)?;
    Ok(())
}

#[cfg(test)]
#[path = "admin_profile_tests.rs"]
mod tests;
