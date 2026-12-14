use std::path::PathBuf;

use clap::{Args, CommandFactory, Parser, Subcommand};

#[cfg(feature = "admin")]
#[path = "admin_profile.rs"]
mod admin_profile;
#[cfg(feature = "admin")]
pub use admin_profile::run_admin_profile;

#[derive(Debug, Parser)]
#[command(
    name = "cc-lb",
    version,
    about = "Anthropic-compatible cc-lb reverse proxy"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    pub fn command() -> clap::Command {
        let version: &'static str = Box::leak(crate::version::format_version().into_boxed_str());
        <Self as CommandFactory>::command().version(version)
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    Serve {
        #[arg(long, value_name = "PATH")]
        config: PathBuf,
        #[arg(long, value_name = "PATH")]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        strict_preflight: bool,
    },
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    Admin {
        #[arg(long, value_name = "URL")]
        base_url: String,
        #[command(subcommand)]
        command: AdminCommand,
    },
    /// Inspect or replace the deployment-owned admin admission profile.
    AdminProfile {
        #[command(subcommand)]
        command: AdminProfileCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum AdminProfileCommand {
    /// Compare the loaded admission profile with the policy database.
    Show {
        #[arg(long, value_name = "PATH")]
        config: PathBuf,
    },
    /// Adopt the intended admission profile while admin ingress is drained.
    Replace {
        #[arg(long, value_name = "PATH")]
        config: PathBuf,
        /// Stored fingerprint reported by admin-profile show.
        #[arg(long, value_name = "HEX")]
        expected_fingerprint: String,
        /// Settings etag reported by admin-profile show.
        #[arg(long, value_name = "N")]
        expected_settings_etag: u64,
        /// File containing the raw break-glass bearer token.
        #[arg(
            long,
            value_name = "PATH",
            conflicts_with = "preflight_access_jwt_file"
        )]
        preflight_bearer_file: Option<PathBuf>,
        /// File containing the Access JWT for the intended human manager.
        #[arg(long, value_name = "PATH")]
        preflight_access_jwt_file: Option<PathBuf>,
        /// Select the credential header by provider ID if Access providers use different headers.
        #[arg(long, value_name = "ID", requires = "preflight_access_jwt_file")]
        preflight_access_provider: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AdminCommand {
    Health,
    Upstreams {
        #[command(subcommand)]
        command: AdminUpstreamsCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum AdminUpstreamsCommand {
    List,
    #[command(visible_alias = "import")]
    Credential(AdminCredentialArgs),
}

#[derive(Debug, Args)]
pub struct AdminCredentialArgs {
    /// Existing upstream ID to update; omit to create a new upstream.
    #[arg(long)]
    pub id: Option<String>,
    /// JSON file (or `-` for stdin) with upstream fields, credentials, or destination.
    #[arg(long, value_name = "PATH")]
    pub input: PathBuf,
    /// Revision required when updating an existing upstream.
    #[arg(long)]
    pub revision: Option<u64>,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    Validate {
        #[arg(long, value_name = "PATH")]
        config: PathBuf,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_health_command_parses() {
        let cli = Cli::try_parse_from([
            "cc-lb",
            "admin",
            "--base-url",
            "http://127.0.0.1:9090",
            "health",
        ])
        .expect("admin health command should parse");

        assert!(matches!(cli.command, Some(Command::Admin { .. })));
    }

    #[test]
    fn admin_upstreams_list_command_parses() {
        let cli = Cli::try_parse_from([
            "cc-lb",
            "admin",
            "--base-url",
            "http://127.0.0.1:9090",
            "upstreams",
            "list",
        ])
        .expect("admin upstreams list command should parse");

        assert!(matches!(cli.command, Some(Command::Admin { .. })));
    }
    #[test]
    fn admin_credential_import_parses_from_stdin() {
        let cli = Cli::try_parse_from([
            "cc-lb",
            "admin",
            "--base-url",
            "http://127.0.0.1:9090",
            "upstreams",
            "credential",
            "--input",
            "-",
        ])
        .expect("credential import command should parse");
        assert!(matches!(
            cli.command,
            Some(Command::Admin {
                command: AdminCommand::Upstreams {
                    command: AdminUpstreamsCommand::Credential(args),
                },
                ..
            }) if args.input.as_os_str() == "-" && args.id.is_none()
        ));
    }

    #[test]
    fn admin_credential_import_alias_parses_replacement() {
        let cli = Cli::try_parse_from([
            "cc-lb",
            "admin",
            "--base-url",
            "http://127.0.0.1:9090",
            "upstreams",
            "import",
            "--id",
            "b92d314f-70e1-4337-91c4-d83ff2422973",
            "--revision",
            "3",
            "--input",
            "credential.json",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Admin {
                command: AdminCommand::Upstreams {
                    command: AdminUpstreamsCommand::Credential(args),
                },
                ..
            }) if args.input.as_os_str() == "credential.json"
                && args.id.as_deref() == Some("b92d314f-70e1-4337-91c4-d83ff2422973")
                && args.revision == Some(3)
        ));
    }
}
