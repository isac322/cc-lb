#![deny(unsafe_code)]

use std::io::{Read, Write};
use std::process::ExitCode;

use cc_lb_server::app::{BuildError, ServeError};
use cc_lb_server::cli::{
    AdminCommand, AdminCredentialArgs, AdminUpstreamsCommand, Cli, Command, ConfigCommand,
    run_admin_profile,
};
use cc_lb_server::{run_serve, serve_error_exit_code, validate};
use cc_lb_storage_api::{WarmupLane, upstream::UpstreamKind};
use clap::FromArgMatches;
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Map, Value};
use thiserror::Error;
use uuid::Uuid;

#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

/// Configures jemalloc to purge unused memory in the background after ten seconds.
///
/// jemalloc reads this exported, NUL-terminated string before allocator initialization.
#[allow(non_upper_case_globals)]
#[allow(
    unsafe_code,
    reason = "jemalloc requires this exported C-ABI configuration symbol"
)]
#[unsafe(export_name = "malloc_conf")]
pub static malloc_conf: &[u8] =
    b"background_thread:true,dirty_decay_ms:10000,muzzy_decay_ms:10000\0";
#[derive(Debug, Error)]
enum AdminCliError {
    #[error("missing required environment variable CC_LB_ADMIN_TOKEN")]
    MissingToken,
    #[error("admin request failed")]
    Request(#[source] reqwest::Error),
    #[error("admin API returned HTTP status {status}{detail}")]
    HttpStatus { status: StatusCode, detail: String },
    #[error("failed to write admin response: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid credential JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    InvalidInput(&'static str),
    #[error("invalid Google credential: {0}")]
    InvalidGoogleCredential(&'static str),
    #[error(
        "upstream {id} has committed changes; check its state before retrying with --id and --revision: {source}"
    )]
    PartialWrite {
        id: Uuid,
        #[source]
        source: Box<Self>,
    },
}

enum RunError {
    Validation(validate::ValidateError),
    Serve(cc_lb_server::app::ServeError),
    Cli(clap::Error),
    Admin(AdminCliError),
    AdminProfile(anyhow::Error),
    Runtime(std::io::Error),
    Help(std::io::Error),
}

const ADMIN_TOKEN_ENV: &str = "CC_LB_ADMIN_TOKEN";
const UPSTREAMS_ROUTE: &str = "/admin/v1/upstreams";

async fn run_admin(base_url: &str, command: AdminCommand) -> Result<(), AdminCliError> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let client = reqwest::Client::builder()
        .build()
        .map_err(AdminCliError::Request)?;
    let base_url = base_url.trim_end_matches('/');
    let response = match command {
        AdminCommand::Health => {
            let response = client
                .get(format!("{base_url}/admin/health"))
                .send()
                .await
                .map_err(AdminCliError::Request)?;
            check_admin_status(response).await?
        }
        AdminCommand::Upstreams {
            command: AdminUpstreamsCommand::List,
        } => {
            AdminApi::new(&client, base_url)?
                .request(Method::GET, UPSTREAMS_ROUTE, None, None)
                .await?
        }
        AdminCommand::Upstreams {
            command: AdminUpstreamsCommand::Credential(args),
        } => import_upstream_credential(&client, base_url, args).await?,
    };
    let body = response.bytes().await.map_err(AdminCliError::Request)?;
    std::io::stdout().lock().write_all(&body)?;
    Ok(())
}

struct AdminApi<'a> {
    client: &'a reqwest::Client,
    base_url: &'a str,
    token: String,
}

impl<'a> AdminApi<'a> {
    fn new(client: &'a reqwest::Client, base_url: &'a str) -> Result<Self, AdminCliError> {
        let token = std::env::var(ADMIN_TOKEN_ENV).map_err(|_| AdminCliError::MissingToken)?;
        Ok(Self {
            client,
            base_url,
            token,
        })
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        revision: Option<u64>,
        body: Option<&Map<String, Value>>,
    ) -> Result<reqwest::Response, AdminCliError> {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base_url))
            .bearer_auth(&self.token);
        if let Some(revision) = revision {
            request = request.header("If-Match", revision.to_string());
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        check_admin_status(request.send().await.map_err(AdminCliError::Request)?).await
    }
}

async fn check_admin_status(
    response: reqwest::Response,
) -> Result<reqwest::Response, AdminCliError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    // Only the code and the field name: a message can quote a value of the
    // request, and that may be a secret in the wrong field.
    let body = response.json::<Value>().await.unwrap_or_default();
    let mut detail = String::new();
    let error = &body["error"];
    if let Some(error) = error.as_str().or_else(|| error["code"].as_str()) {
        detail = format!(": {error}");
        if let Some(field) = body["field"].as_str() {
            detail.push_str(&format!(" (field: {field})"));
        }
    }
    Err(AdminCliError::HttpStatus { status, detail })
}

#[derive(Deserialize)]
struct UpstreamReceipt {
    id: Uuid,
    spec_revision: u64,
}

struct CredentialWrite {
    subresource: &'static str,
    body: Map<String, Value>,
}

async fn import_upstream_credential(
    client: &reqwest::Client,
    base_url: &str,
    args: AdminCredentialArgs,
) -> Result<reqwest::Response, AdminCliError> {
    let input = if args.input.as_os_str() == "-" {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input)?;
        input
    } else {
        std::fs::read_to_string(&args.input)?
    };
    if input.trim().is_empty() {
        return Err(AdminCliError::InvalidInput("credential input is empty"));
    }
    let Value::Object(mut spec) = serde_json::from_str(&input)? else {
        return Err(AdminCliError::InvalidInput(
            "credential input must be a JSON object",
        ));
    };
    drop(input);
    let api = AdminApi::new(client, base_url)?;
    let existing = args
        .id
        .map(|id| -> Result<_, AdminCliError> {
            let spec_revision = args.revision.ok_or(AdminCliError::InvalidInput(
                "--revision is required when updating an upstream",
            ))?;
            let id = Uuid::parse_str(&id)
                .map_err(|_| AdminCliError::InvalidInput("--id must be an upstream UUID"))?;
            Ok(UpstreamReceipt { id, spec_revision })
        })
        .transpose()?;
    let Some(credential) = split_credential(&mut spec, existing.is_none())? else {
        return match existing {
            Some(upstream) => {
                api.request(
                    Method::PUT,
                    &format!("{UPSTREAMS_ROUTE}/{}", upstream.id),
                    Some(upstream.spec_revision),
                    Some(&spec),
                )
                .await
            }
            None => {
                api.request(Method::POST, UPSTREAMS_ROUTE, None, Some(&spec))
                    .await
            }
        };
    };

    let oauth = credential.subresource == "oauth-credential";
    let enable_warmup = oauth && defer_oauth_import_warmup(&mut spec, existing.is_none());
    let (upstream, wrote_spec) = if let Some(upstream) = existing {
        if spec.is_empty() {
            (upstream, false)
        } else {
            if matches!(
                credential.subresource,
                "api-key" | "google-credential" | "wif-credential"
            ) {
                // The install checks the new credential against the saved spec
                // and intended destination. Don't probe the previous pairing.
                spec.insert("skip_preflight".to_owned(), Value::Bool(true));
            }
            let updated = api
                .request(
                    Method::PUT,
                    &format!("{UPSTREAMS_ROUTE}/{}", upstream.id),
                    Some(upstream.spec_revision),
                    Some(&spec),
                )
                .await?;
            (updated.json().await.map_err(AdminCliError::Request)?, true)
        }
    } else {
        let created = api
            .request(Method::POST, UPSTREAMS_ROUTE, None, Some(&spec))
            .await?;
        (created.json().await.map_err(AdminCliError::Request)?, true)
    };

    let id = upstream.id;
    let partial = |source| AdminCliError::PartialWrite {
        id,
        source: Box::new(source),
    };
    let path = format!("{UPSTREAMS_ROUTE}/{id}");
    let response = api
        .request(
            Method::PUT,
            &format!("{path}/{}", credential.subresource),
            Some(upstream.spec_revision),
            Some(&credential.body),
        )
        .await
        .map_err(|error| if wrote_spec { partial(error) } else { error })?;
    if enable_warmup {
        let installed: UpstreamReceipt = response
            .json()
            .await
            .map_err(|error| partial(AdminCliError::Request(error)))?;
        let warmup = Map::from_iter([("warmup_enabled".to_owned(), Value::Bool(true))]);
        return api
            .request(
                Method::PUT,
                &path,
                Some(installed.spec_revision),
                Some(&warmup),
            )
            .await
            .map_err(partial);
    }
    Ok(response)
}

/// Preserve the normal warmup default without enabling it on an empty shell.
fn defer_oauth_import_warmup(spec: &mut Map<String, Value>, creating: bool) -> bool {
    let setting = spec.get("warmup_enabled");
    let enable = if creating {
        spec.get("kind")
            .and_then(|kind| UpstreamKind::deserialize(kind).ok())
            .is_some_and(|kind| match setting {
                None | Some(Value::Null) => WarmupLane::enabled_by_default(kind),
                Some(setting) => {
                    setting.as_bool() == Some(true) && !WarmupLane::lanes_for_kind(kind).is_empty()
                }
            })
    } else {
        setting.and_then(Value::as_bool) == Some(true)
    };
    if enable {
        if creating {
            spec.insert("warmup_enabled".to_owned(), Value::Bool(false));
        } else {
            spec.remove("warmup_enabled");
        }
    }
    enable
}

/// Turns the contents of a Muse Code `auth.json` into `oauth_tokens`. Only the
/// login is sent; any API key in the file stays on this machine.
fn take_muse_code_login(
    spec: &mut Map<String, Value>,
    providers: Value,
) -> Result<(), AdminCliError> {
    use cc_lb_oauth_protocol::{MuseImportError, parse_muse_import};

    if ["oauth_tokens", "oauth_token_bundle"]
        .iter()
        .any(|field| spec.contains_key(*field))
    {
        return Err(AdminCliError::InvalidInput(
            "provide either a Muse Code auth.json or oauth_tokens, not both",
        ));
    }
    let document = Value::Object(Map::from_iter([("providers".to_owned(), providers)]));
    let grant = parse_muse_import(&document).map_err(|error| {
        AdminCliError::InvalidInput(match error {
            MuseImportError::ApiKeyOnly => {
                "this auth.json holds only an API key; create a muse_api_key upstream with api_key_value instead"
            }
            MuseImportError::MissingAccessToken => "auth.json has no Muse Code access_token",
            MuseImportError::InvalidRefreshToken => "auth.json refresh_token must be a string",
        })
    })?;
    spec.insert("oauth_tokens".to_owned(), serde_json::to_value(grant)?);
    Ok(())
}

fn split_credential(
    spec: &mut Map<String, Value>,
    create: bool,
) -> Result<Option<CredentialWrite>, AdminCliError> {
    let base_url = spec.remove("base_url").filter(|value| !value.is_null());
    if base_url.as_ref().is_some_and(|value| !value.is_string()) {
        return Err(AdminCliError::InvalidInput("base_url must be a URL string"));
    }
    let clear_base_url = match spec.remove("clear_base_url") {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(_) => {
            return Err(AdminCliError::InvalidInput(
                "clear_base_url must be a boolean",
            ));
        }
    };
    if base_url.is_some() && clear_base_url {
        return Err(AdminCliError::InvalidInput(
            "provide either base_url or clear_base_url, not both",
        ));
    }
    let providers = spec.remove("providers");
    let from_muse_code = providers.is_some();
    if let Some(providers) = providers {
        take_muse_code_login(spec, providers)?;
    }
    let tokens = spec.remove("oauth_tokens");
    let bundle = spec.remove("oauth_token_bundle");
    if tokens.is_some() && bundle.is_some() {
        return Err(AdminCliError::InvalidInput(
            "provide either oauth_tokens or oauth_token_bundle, not both",
        ));
    }
    let tokens = tokens.or(bundle).filter(|value| !value.is_null());
    let key = spec
        .remove("api_key_value")
        .filter(|value| !value.is_null());
    let google = spec
        .remove("google_credential")
        .filter(|value| !value.is_null());
    let wif = spec.remove("wif_config").filter(|value| !value.is_null());
    let mut body = Map::new();
    let subresource = match (tokens, key, google, wif) {
        (Some(tokens), None, None, None) => {
            body.insert("oauth_tokens".to_owned(), tokens);
            move_field(spec, &mut body, "project_id");
            if from_muse_code {
                // Muse Code owns the file and may add keys to it. Keep only the
                // settings that a Muse upstream has.
                spec.retain(|field, _| {
                    matches!(
                        field.as_str(),
                        "name" | "kind" | "enabled" | "warmup_enabled" | "warmup_dialect_plugin"
                    )
                });
            }
            "oauth-credential"
        }
        (None, Some(key), None, None) => {
            if !key.is_string() {
                return Err(AdminCliError::InvalidInput(
                    "api_key_value must be a string",
                ));
            }
            body.insert("api_key_value".to_owned(), key);
            move_field(spec, &mut body, "workspace_id");
            if !create {
                move_field(spec, &mut body, "clear_workspace_id");
            }
            move_field(spec, &mut body, "skip_preflight");
            "api-key"
        }
        (None, None, Some(google), None) => {
            let raw = google.as_str().ok_or(AdminCliError::InvalidInput(
                "google_credential must contain a JSON string",
            ))?;
            let canonical = cc_lb_vertex_auth::parse_credential(raw.as_bytes())
                .map_err(|error| AdminCliError::InvalidGoogleCredential(error.code()))?;
            let cred_type = serde_json::to_value(canonical.credential_type())?;
            if create {
                spec.insert("vertex_credential_type".to_owned(), cred_type.clone());
                if spec.get("project_id").is_none_or(Value::is_null)
                    && let Some(project_id) = canonical.project_id()
                {
                    spec.insert(
                        "project_id".to_owned(),
                        Value::String(project_id.to_owned()),
                    );
                }
            }
            body.insert("vertex_credential_type".to_owned(), cred_type);
            if !create {
                move_field(spec, &mut body, "vertex_credential_type");
            }
            body.insert("google_credential".to_owned(), google);
            move_field(spec, &mut body, "skip_preflight");
            "google-credential"
        }
        (None, None, None, Some(wif)) => {
            if create {
                match spec.get("credential_mode") {
                    None | Some(Value::Null) => {
                        spec.insert(
                            "credential_mode".to_owned(),
                            Value::String("wif".to_owned()),
                        );
                    }
                    Some(Value::String(mode)) if mode == "wif" => {}
                    Some(_) => {
                        return Err(AdminCliError::InvalidInput(
                            "wif_config requires credential_mode 'wif'",
                        ));
                    }
                }
                if clear_base_url {
                    return Err(AdminCliError::InvalidInput(
                        "clear_base_url cannot be set when creating a WIF upstream",
                    ));
                }
                spec.insert("wif_config".to_owned(), wif);
                if let Some(base_url) = base_url {
                    spec.insert("base_url".to_owned(), base_url);
                }
                return Ok(None);
            }
            // On Vertex, `project_id` is a setting of the upstream; the
            // credential route calls it `vertex_project_id`.
            let google = matches!(
                wif.pointer("/exchange/kind").and_then(Value::as_str),
                Some("google_sts" | "google_direct_metadata")
            );
            if !google {
                move_field(spec, &mut body, "project_id");
            }
            // The server checks the list against the location written with it.
            if !spec.contains_key("location") {
                move_field(spec, &mut body, "fallback_locations");
            }
            for field in [
                "openai_org_id",
                "clear_openai_org_id",
                "clear_project_id",
                "vertex_project_id",
                "vertex_location",
                "skip_preflight",
                "allow_unverified",
            ] {
                move_field(spec, &mut body, field);
            }
            body.insert("wif_config".to_owned(), wif);
            "wif-credential"
        }
        (None, None, None, None) if base_url.is_some() || clear_base_url => "destination",
        (None, None, None, None) => return Ok(None),
        _ => {
            return Err(AdminCliError::InvalidInput(
                "provide only one upstream credential family",
            ));
        }
    };
    if let Some(base_url) = base_url {
        body.insert("base_url".to_owned(), base_url);
    } else if clear_base_url {
        body.insert("clear_base_url".to_owned(), Value::Bool(true));
    }
    Ok(Some(CredentialWrite { subresource, body }))
}

fn move_field(source: &mut Map<String, Value>, destination: &mut Map<String, Value>, field: &str) {
    if let Some(value) = source.remove(field) {
        destination.insert(field.to_owned(), value);
    }
}

fn main() -> ExitCode {
    cc_lb_server::build_meta::init(
        option_env!("CC_LB_GIT_SHA"),
        option_env!("CC_LB_BUILD_TIME"),
    );

    if version_requested() {
        println!("{}", cc_lb_server::version::compact_version());
        return ExitCode::SUCCESS;
    }

    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(RunError::Validation(error)) => {
            eprintln!("validation: failed: {error}");
            ExitCode::from(2)
        }
        Err(RunError::Serve(
            ServeError::Preflight(error) | ServeError::Build(BuildError::Preflight(error)),
        )) => {
            eprintln!("preflight: failed: {error}");
            ExitCode::from(2)
        }
        Err(RunError::Serve(error)) => {
            eprintln!("{error}");
            serve_error_exit_code(&error)
        }
        Err(RunError::Cli(error)) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
        Err(RunError::Admin(error)) => {
            eprintln!("admin: failed: {error}");
            ExitCode::FAILURE
        }
        Err(RunError::AdminProfile(error)) => {
            eprintln!("admin-profile: failed: {error}");
            ExitCode::FAILURE
        }
        Err(RunError::Runtime(error)) => {
            eprintln!("failed to build tokio runtime: {error}");
            ExitCode::FAILURE
        }
        Err(RunError::Help(error)) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn version_requested() -> bool {
    std::env::args_os()
        .skip(1)
        .any(|arg| arg == "-V" || arg == "--version")
}

fn run() -> Result<(), RunError> {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).map_err(RunError::Cli)?;
    let clock: cc_lb_clock::ClockHandle = std::sync::Arc::new(cc_lb_clock::SystemClock);

    match cli.command {
        Some(Command::Serve {
            config,
            data_dir,
            strict_preflight,
        }) => {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(RunError::Runtime)?;
            runtime
                .block_on(run_serve(
                    &config,
                    data_dir.as_deref(),
                    strict_preflight,
                    clock.clone(),
                ))
                .map_err(RunError::Serve)
        }
        Some(Command::Config {
            command: ConfigCommand::Validate { config },
        }) => validate::run(&config, clock.clone()).map_err(RunError::Validation),
        Some(Command::Admin { base_url, command }) => {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(RunError::Runtime)?;
            runtime
                .block_on(run_admin(&base_url, command))
                .map_err(RunError::Admin)
        }
        Some(Command::AdminProfile { command }) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(RunError::Runtime)?;
            runtime
                .block_on(run_admin_profile(command, clock))
                .map_err(RunError::AdminProfile)
        }
        None => {
            let mut command = Cli::command();
            command.print_help().map_err(RunError::Help)?;
            println!();
            Ok(())
        }
    }
}

#[cfg(test)]
mod wif_cli_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credential_import_turns_on_muse_warmup_only_when_asked() {
        for (kind, setting, expected) in [
            ("muse_oauth", Value::Null, false),
            ("muse_oauth", json!(false), false),
            ("muse_oauth", json!(true), true),
            ("anthropic_oauth", Value::Null, true),
            ("anthropic_oauth", json!(false), false),
            ("xai_oauth", json!(true), false),
        ] {
            let mut spec = Map::from_iter([
                ("kind".to_owned(), json!(kind)),
                ("warmup_enabled".to_owned(), setting.clone()),
            ]);
            assert_eq!(
                defer_oauth_import_warmup(&mut spec, true),
                expected,
                "{kind} {setting}"
            );
        }
        let mut unset = Map::from_iter([("kind".to_owned(), json!("muse_oauth"))]);
        assert!(!defer_oauth_import_warmup(&mut unset, true));
    }

    #[test]
    fn split_credential_reads_a_muse_code_auth_file_without_sending_its_api_key() {
        let auth = |meta: Value| {
            let Value::Object(spec) = json!({
                "schema_version": 1,
                "providers": {"meta": meta},
            }) else {
                unreachable!()
            };
            spec
        };
        let mut spec = auth(json!({
            "access_token": "muse-oauth-test", "api_key": "LLM_1_test", "mechanism": "oauth"
        }));
        let write = split_credential(&mut spec, false)
            .expect("valid auth.json")
            .expect("credential write");
        assert_eq!(write.subresource, "oauth-credential");
        assert_eq!(
            Value::Object(write.body),
            json!({"oauth_tokens": {"access_token": "muse-oauth-test"}})
        );
        assert!(spec.is_empty());

        let error = split_credential(&mut auth(json!({"api_key": "LLM_1_test"})), false)
            .err()
            .expect("a key-only file is refused before any request");
        let rendered = error.to_string();
        assert!(rendered.contains("muse_api_key"));
        assert!(!rendered.contains("LLM_1_test"));
    }

    #[test]
    fn split_credential_handles_wif_create_update_and_rejects_mixed_families() {
        let mut create_spec = json!({
            "name": "cli-wif",
            "kind": "anthropic_api_key",
            "base_url": "https://proxy.example.com",
            "wif_config": { "version": 1 }
        })
        .as_object()
        .unwrap()
        .clone();

        let write = split_credential(&mut create_spec, true).unwrap();
        assert!(write.is_none());
        assert_eq!(create_spec["credential_mode"], "wif");
        assert_eq!(create_spec["base_url"], "https://proxy.example.com");
        assert!(create_spec.contains_key("wif_config"));

        let mut update_spec = json!({
            "name": "cli-wif-updated",
            "base_url": "https://proxy2.example.com",
            "skip_preflight": true,
            "wif_config": { "version": 1 }
        })
        .as_object()
        .unwrap()
        .clone();

        let update_write = split_credential(&mut update_spec, false)
            .unwrap()
            .expect("update should produce wif-credential subresource");
        assert_eq!(update_write.subresource, "wif-credential");
        assert_eq!(update_write.body["skip_preflight"], true);
        assert_eq!(update_write.body["base_url"], "https://proxy2.example.com");
        assert!(!update_spec.contains_key("wif_config"));
        assert!(!update_spec.contains_key("base_url"));

        let mut mixed_spec = json!({
            "api_key_value": "sk-test",
            "wif_config": { "version": 1 }
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(matches!(
            split_credential(&mut mixed_spec, true),
            Err(AdminCliError::InvalidInput(_))
        ));
    }
}
