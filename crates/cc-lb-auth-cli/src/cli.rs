use std::ffi::OsString;
use std::path::PathBuf;

use lexopt::Arg::{Long, Short, Value};

use crate::{AuthCliError, Result};

pub const HELP_TEXT: &str = "\
cc-lb-auth - Minimal federated auth helper for cc-lb proxies

USAGE:
  cc-lb-auth <COMMAND> [OPTIONS]

COMMANDS:
  token    Print a short-lived cc-lb bearer token (for apiKeyHelper / !command)
  login    Authenticate with an OIDC provider (PKCE loopback or Device Code)
  status   Show cached token and session status (never prints secrets)
  logout   Clear cached token and stored OIDC session

OPTIONS:
  -p, --profile <NAME>    Profile name from config.toml
  -c, --config <PATH>     Path to config TOML (default: ~/.config/cc-lb-auth/config.toml)
      --cache-dir <PATH>  Override token cache directory
  -h, --help              Show help
  -V, --version           Show version

TOKEN OPTIONS:
      --force-refresh     Bypass cached token and force re-exchange
      --format <raw|json> Output format (default: raw)

LOGIN OPTIONS:
      --device-code       Use OAuth 2.0 Device Authorization Grant (RFC 8628)
      --no-browser        Do not auto-open browser during PKCE login

STATUS OPTIONS:
      --json              Output status as JSON
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Raw,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenOpts {
    pub profile: Option<String>,
    pub config: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub force_refresh: bool,
    pub format: OutputFormat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginOpts {
    pub profile: Option<String>,
    pub config: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub device_code: bool,
    pub no_browser: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusOpts {
    pub profile: Option<String>,
    pub config: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogoutOpts {
    pub profile: Option<String>,
    pub config: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Token(TokenOpts),
    Login(LoginOpts),
    Status(StatusOpts),
    Logout(LogoutOpts),
}

pub fn parse_args<I, S>(args: I) -> Result<Command>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let os_args =
        std::iter::once(OsString::from("cc-lb-auth")).chain(args.into_iter().map(Into::into));
    let mut parser = lexopt::Parser::from_iter(os_args);

    let subcommand = match parser
        .next()
        .map_err(|e| AuthCliError::Usage(e.to_string()))?
    {
        None => return Ok(Command::Help),
        Some(Short('h')) | Some(Long("help")) => return Ok(Command::Help),
        Some(Short('V')) | Some(Long("version")) => return Ok(Command::Version),
        Some(Value(val)) => val.to_string_lossy().into_owned(),
        Some(other) => {
            return Err(AuthCliError::Usage(format!(
                "expected subcommand before {other:?}"
            )));
        }
    };

    let mut profile: Option<String> = None;
    let mut config: Option<PathBuf> = None;
    let mut cache_dir: Option<PathBuf> = None;
    let mut force_refresh = false;
    let mut format = OutputFormat::Raw;
    let mut device_code = false;
    let mut no_browser = false;
    let mut json = false;

    while let Some(arg) = parser
        .next()
        .map_err(|e| AuthCliError::Usage(e.to_string()))?
    {
        match arg {
            Short('h') | Long("help") => return Ok(Command::Help),
            Short('V') | Long("version") => return Ok(Command::Version),
            Short('p') | Long("profile") => {
                let val = parser
                    .value()
                    .map_err(|e| AuthCliError::Usage(e.to_string()))?;
                profile = Some(val.to_string_lossy().into_owned());
            }
            Short('c') | Long("config") => {
                let val = parser
                    .value()
                    .map_err(|e| AuthCliError::Usage(e.to_string()))?;
                config = Some(PathBuf::from(val));
            }
            Long("cache-dir") => {
                let val = parser
                    .value()
                    .map_err(|e| AuthCliError::Usage(e.to_string()))?;
                cache_dir = Some(PathBuf::from(val));
            }
            Long("force-refresh") if subcommand == "token" => {
                force_refresh = true;
            }
            Long("format") if subcommand == "token" => {
                let val = parser
                    .value()
                    .map_err(|e| AuthCliError::Usage(e.to_string()))?;
                let raw = val.to_string_lossy();
                format = match raw.as_ref() {
                    "raw" => OutputFormat::Raw,
                    "json" => OutputFormat::Json,
                    other => {
                        return Err(AuthCliError::Usage(format!(
                            "invalid --format '{other}', expected 'raw' or 'json'"
                        )));
                    }
                };
            }
            Long("device-code") if subcommand == "login" => {
                device_code = true;
            }
            Long("no-browser") if subcommand == "login" => {
                no_browser = true;
            }
            Long("json") if subcommand == "status" => {
                json = true;
            }
            other => {
                return Err(AuthCliError::Usage(format!(
                    "unexpected argument {:?} for subcommand '{subcommand}'",
                    other.unexpected()
                )));
            }
        }
    }

    match subcommand.as_str() {
        "token" => Ok(Command::Token(TokenOpts {
            profile,
            config,
            cache_dir,
            force_refresh,
            format,
        })),
        "login" => Ok(Command::Login(LoginOpts {
            profile,
            config,
            cache_dir,
            device_code,
            no_browser,
        })),
        "status" => Ok(Command::Status(StatusOpts {
            profile,
            config,
            cache_dir,
            json,
        })),
        "logout" => Ok(Command::Logout(LogoutOpts {
            profile,
            config,
            cache_dir,
        })),
        "help" => Ok(Command::Help),
        other => Err(AuthCliError::Usage(format!("unknown subcommand '{other}'"))),
    }
}
