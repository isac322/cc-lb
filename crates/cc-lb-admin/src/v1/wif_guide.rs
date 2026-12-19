use cc_lb_config::{UpstreamWifIdentityConfig, UpstreamWifIdentityKind, WifTargetProvider};
use cc_lb_wif::UnverifiedJwtClaims;
use cc_lb_wif_runtime::IssuerReachability;
use serde::{Deserialize, Serialize};

pub const ANTHROPIC_CONSOLE_URL: &str = "https://platform.claude.com/keys/workload-identity";
pub const OPENAI_CONSOLE_URL: &str =
    "https://platform.openai.com/settings/organization/security/workload-identity-provider";
pub const GCP_WIF_CONSOLE_URL: &str =
    "https://console.cloud.google.com/iam-admin/workload-identity-pools";
pub const GCP_IAM_CONSOLE_URL: &str = "https://console.cloud.google.com/iam-admin/iam";

pub const ANTHROPIC_DEFAULT_AUDIENCE: &str = "https://api.anthropic.com";
pub const OPENAI_DEFAULT_AUDIENCE: &str = "https://api.openai.com/v1";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InspectStage1Request {
    pub(super) identity_id: String,
    pub(super) provider: WifTargetProvider,
    #[serde(default)]
    pub(super) exchange_kind: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(super) struct InspectedClaimsSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) iss: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) sub: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) aud: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) exp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) iat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) azp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) appid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) oid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) google_project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) k8s_namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) k8s_service_account: Option<String>,
}

impl From<&UnverifiedJwtClaims> for InspectedClaimsSummary {
    fn from(c: &UnverifiedJwtClaims) -> Self {
        Self {
            iss: c.iss.clone(),
            sub: c.sub.clone(),
            aud: c.aud.clone(),
            email: c.email.clone(),
            exp: c.exp,
            iat: c.iat,
            azp: c.azp.clone(),
            appid: c.appid.clone(),
            oid: c.oid.clone(),
            google_project_id: c.google_project_id.clone(),
            k8s_namespace: c.k8s_namespace.clone(),
            k8s_service_account: c.k8s_service_account.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(super) struct WifRegistrationField {
    pub(super) label: String,
    pub(super) value: String,
    #[serde(default)]
    pub(super) copyable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) hint: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(super) struct WifRegistrationStep {
    pub(super) title: String,
    pub(super) action: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) fields: Vec<WifRegistrationField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) cli_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) cli_command: Option<String>,
    #[serde(default)]
    pub(super) cli_expanded_by_default: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(super) struct InspectStage1Response {
    pub(super) identity_id: String,
    pub(super) provider: WifTargetProvider,
    pub(super) exchange_kind: String,
    pub(super) compatible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) incompatibility_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) recommended_alternative: Option<String>,
    pub(super) console_url: String,
    pub(super) console_label: String,
    pub(super) probe_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) probe_error: Option<String>,
    pub(super) issuer_reachability: IssuerReachability,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) claims: Option<InspectedClaimsSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) default_audience: Option<String>,
    pub(super) requires_custom_audience: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) warnings: Vec<String>,
    #[serde(default)]
    pub(super) registration_steps: Vec<WifRegistrationStep>,
}

fn copy_field(label: impl Into<String>, value: impl Into<String>) -> WifRegistrationField {
    WifRegistrationField {
        label: label.into(),
        value: value.into(),
        copyable: true,
        hint: None,
    }
}

fn copy_field_hint(
    label: impl Into<String>,
    value: impl Into<String>,
    hint: impl Into<String>,
) -> WifRegistrationField {
    WifRegistrationField {
        label: label.into(),
        value: value.into(),
        copyable: true,
        hint: Some(hint.into()),
    }
}

fn plain_field(
    label: impl Into<String>,
    value: impl Into<String>,
    hint: Option<&str>,
) -> WifRegistrationField {
    WifRegistrationField {
        label: label.into(),
        value: value.into(),
        copyable: false,
        hint: hint.map(str::to_owned),
    }
}

pub(super) fn resolve_exchange_kind(
    provider: WifTargetProvider,
    requested: Option<&str>,
) -> &'static str {
    match provider {
        WifTargetProvider::Anthropic => "anthropic_rfc7523",
        WifTargetProvider::Openai => "openai_rfc8693",
        WifTargetProvider::Gemini | WifTargetProvider::Vertex => match requested {
            Some("google_direct_metadata") => "google_direct_metadata",
            _ => "google_sts",
        },
    }
}

fn k8s_subject(
    identity: &UpstreamWifIdentityConfig,
    claims: Option<&UnverifiedJwtClaims>,
) -> String {
    if let Some(sub) = claims.and_then(|c| c.sub.as_deref()) {
        return sub.to_owned();
    }
    let ns = claims
        .and_then(|c| c.k8s_namespace.as_deref())
        .or(identity.namespace.as_deref())
        .unwrap_or("<NAMESPACE>");
    let sa = claims
        .and_then(|c| c.k8s_service_account.as_deref())
        .or(identity.service_account.as_deref())
        .unwrap_or("<SERVICE_ACCOUNT>");
    format!("system:serviceaccount:{ns}:{sa}")
}

fn extract_entra_tenant_id(issuer: Option<&str>) -> Option<String> {
    let raw = issuer?.trim();
    if let Some(rest) = raw.strip_prefix("https://login.microsoftonline.com/") {
        return rest
            .split('/')
            .next()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    if let Some(rest) = raw.strip_prefix("https://sts.windows.net/") {
        return rest
            .split('/')
            .next()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    None
}

fn extract_gcp_project_from_sa_email(email: &str) -> Option<String> {
    let trimmed = email.trim();
    let (local, domain) = trimmed.split_once('@')?;
    if local.is_empty() || domain.contains('@') {
        return None;
    }
    let lowered_domain = domain.to_ascii_lowercase();
    let project = lowered_domain.strip_suffix(".iam.gserviceaccount.com")?;
    if project.is_empty()
        || project.contains('.')
        || project.contains('/')
        || project.bytes().any(|b| b.is_ascii_whitespace())
    {
        return None;
    }
    Some(project.to_owned())
}

fn is_github_issuer(iss: Option<&str>) -> bool {
    iss.map(|s| s.trim_end_matches('/')) == Some("https://token.actions.githubusercontent.com")
}

fn is_aws_outbound_issuer(iss: Option<&str>) -> bool {
    iss.map(|s| s.contains(".tokens.sts.global.api.aws"))
        .unwrap_or(false)
}

pub(super) fn build_inspect_response(
    identity: &UpstreamWifIdentityConfig,
    provider: WifTargetProvider,
    exchange_kind: &str,
    probe_ok: bool,
    probe_error: Option<String>,
    claims: Option<&UnverifiedJwtClaims>,
    reachability: IssuerReachability,
) -> InspectStage1Response {
    let provider_restricted =
        !identity.allowed_providers.is_empty() && !identity.allowed_providers.contains(&provider);

    if provider_restricted {
        return InspectStage1Response {
            identity_id: identity.id.clone(),
            provider,
            exchange_kind: exchange_kind.to_owned(),
            compatible: false,
            incompatibility_reason: Some(format!(
                "Identity `{}` restricts allowed_providers and does not permit `{}`.",
                identity.id,
                provider.as_str()
            )),
            recommended_alternative: Some(
                "Choose a different workload identity or update `upstream_wif.identities[].allowed_providers` in deployment config."
                    .to_owned(),
            ),
            console_url: console_for(provider, exchange_kind).0.to_owned(),
            console_label: console_for(provider, exchange_kind).1.to_owned(),
            probe_ok,
            probe_error,
            issuer_reachability: reachability,
            claims: claims.map(InspectedClaimsSummary::from),
            default_audience: default_audience_for(provider, exchange_kind, identity),
            requires_custom_audience: false,
            warnings: Vec::new(),
            registration_steps: Vec::new(),
        };
    }

    if exchange_kind == "google_direct_metadata"
        && identity.kind != UpstreamWifIdentityKind::GcpMetadata
    {
        return InspectStage1Response {
            identity_id: identity.id.clone(),
            provider,
            exchange_kind: exchange_kind.to_owned(),
            compatible: false,
            incompatibility_reason: Some(format!(
                "Google Cloud Direct requires a `gcp_metadata` identity, whereas `{}` uses `{}`.",
                identity.id,
                identity.kind.as_str()
            )),
            recommended_alternative: Some(
                "Switch exchange mode to Google Cloud STS (OIDC/AWS federation) or select a `gcp_metadata` identity on GKE/GCE/Cloud Run."
                    .to_owned(),
            ),
            console_url: GCP_WIF_CONSOLE_URL.to_owned(),
            console_label: "Open Google Cloud Console".to_owned(),
            probe_ok,
            probe_error,
            issuer_reachability: reachability,
            claims: claims.map(InspectedClaimsSummary::from),
            default_audience: None,
            requires_custom_audience: false,
            warnings: Vec::new(),
            registration_steps: Vec::new(),
        };
    }

    if identity.kind == UpstreamWifIdentityKind::AwsSts
        && matches!(
            provider,
            WifTargetProvider::Anthropic | WifTargetProvider::Openai
        )
    {
        let doc_note = match provider {
            WifTargetProvider::Anthropic => {
                "cc-lb's `aws_sts` source produces a SigV4-signed `sts:GetCallerIdentity` envelope meant for Google Cloud STS, whereas Anthropic requires an OIDC JWT (`sts:GetWebIdentityToken` or Kubernetes projected token)."
            }
            WifTargetProvider::Openai => {
                "OpenAI explicitly rejects SigV4-signed requests and AWS STS temporary credentials. Only AWS Outbound Identity Federation (`sts:GetWebIdentityToken`) JWTs or EKS Kubernetes tokens are accepted."
            }
            _ => unreachable!(),
        };
        return InspectStage1Response {
            identity_id: identity.id.clone(),
            provider,
            exchange_kind: exchange_kind.to_owned(),
            compatible: false,
            incompatibility_reason: Some(doc_note.to_owned()),
            recommended_alternative: Some(
                "On Amazon EKS, use a `k8s_token_request` identity. On EC2/ECS/Lambda, write an OIDC JWT from regional `sts:GetWebIdentityToken` to a rotated file and use a `file` identity."
                    .to_owned(),
            ),
            console_url: console_for(provider, exchange_kind).0.to_owned(),
            console_label: console_for(provider, exchange_kind).1.to_owned(),
            probe_ok,
            probe_error,
            issuer_reachability: reachability,
            claims: claims.map(InspectedClaimsSummary::from),
            default_audience: default_audience_for(provider, exchange_kind, identity),
            requires_custom_audience: false,
            warnings: Vec::new(),
            registration_steps: Vec::new(),
        };
    }

    let (console_url, console_label) = console_for(provider, exchange_kind);
    let mut warnings = Vec::new();
    let default_audience = default_audience_for(provider, exchange_kind, identity);
    let requires_custom_audience = identity.kind == UpstreamWifIdentityKind::AzureImds;

    if identity.kind == UpstreamWifIdentityKind::File {
        if let Some(fixed) = identity.fixed_audience.as_deref()
            && let Some(expected_default) = default_audience.as_deref()
            && fixed != expected_default
            && !matches!(
                provider,
                WifTargetProvider::Gemini | WifTargetProvider::Vertex
            )
        {
            warnings.push(format!(
                "Mounted token fixes `aud` to `{fixed}` (provider default is `{expected_default}`). Set provider Audience and Bind & save → Expected audience to `{fixed}`."
            ));
        }
        if let Some(claims) = claims
            && let Some(expected_default) = default_audience.as_deref()
            && !claims.aud.is_empty()
            && !claims.aud.iter().any(|a| a == expected_default)
            && !matches!(
                provider,
                WifTargetProvider::Gemini | WifTargetProvider::Vertex
            )
        {
            warnings.push(format!(
                "Inspected file JWT `aud` is [{}]. Make sure Bind & save → Expected audience matches `{}`.",
                claims.aud.join(", "),
                claims.aud[0]
            ));
        }
    }

    if matches!(
        identity.kind,
        UpstreamWifIdentityKind::K8sTokenRequest | UpstreamWifIdentityKind::SpiffeSocket
    ) && reachability == IssuerReachability::Private
    {
        warnings.push(
            "Private / non-public issuer detected: cloud provider cannot fetch OIDC discovery externally, so you must provide static JWKS public keys and re-upload on signing key rotation."
                .to_owned(),
        );
    }

    if identity.kind == UpstreamWifIdentityKind::SpiffeSocket {
        if let Some(c) = claims
            && (c.iss.is_none() || c.iat.is_none())
        {
            warnings.push(
                "SPIRE JWT-SVID is missing `iss` or `iat`. Configure `jwt_issuer` on SPIRE Server so cloud providers accept the token."
                    .to_owned(),
            );
        } else {
            warnings.push(
                "Requires `jwt_issuer` configured on SPIRE Server so JWT-SVIDs include `iss`, `iat`, and header `kid` (X.509-SVIDs are not supported)."
                    .to_owned(),
            );
        }
    }

    let registration_steps = match (provider, exchange_kind) {
        (WifTargetProvider::Anthropic, _) => {
            anthropic_steps(identity, claims, reachability, default_audience.as_deref())
        }
        (WifTargetProvider::Openai, _) => {
            openai_steps(identity, claims, reachability, default_audience.as_deref())
        }
        (_, "google_direct_metadata") => google_direct_steps(provider, identity, claims),
        (_, "google_sts") => google_sts_steps(provider, identity, claims, reachability),
        _ => Vec::new(),
    };

    InspectStage1Response {
        identity_id: identity.id.clone(),
        provider,
        exchange_kind: exchange_kind.to_owned(),
        compatible: true,
        incompatibility_reason: None,
        recommended_alternative: None,
        console_url: console_url.to_owned(),
        console_label: console_label.to_owned(),
        probe_ok,
        probe_error,
        issuer_reachability: reachability,
        claims: claims.map(InspectedClaimsSummary::from),
        default_audience,
        requires_custom_audience,
        warnings,
        registration_steps,
    }
}

fn console_for(provider: WifTargetProvider, exchange_kind: &str) -> (&'static str, &'static str) {
    match provider {
        WifTargetProvider::Anthropic => (ANTHROPIC_CONSOLE_URL, "Open Claude Console"),
        WifTargetProvider::Openai => (OPENAI_CONSOLE_URL, "Open OpenAI Console"),
        WifTargetProvider::Gemini | WifTargetProvider::Vertex => {
            if exchange_kind == "google_direct_metadata" {
                (GCP_IAM_CONSOLE_URL, "Open Google Cloud IAM")
            } else {
                (GCP_WIF_CONSOLE_URL, "Open Google Cloud Console")
            }
        }
    }
}

fn default_audience_for(
    provider: WifTargetProvider,
    exchange_kind: &str,
    identity: &UpstreamWifIdentityConfig,
) -> Option<String> {
    match (provider, exchange_kind) {
        (WifTargetProvider::Anthropic, _) => Some(
            identity
                .fixed_audience
                .clone()
                .unwrap_or_else(|| ANTHROPIC_DEFAULT_AUDIENCE.to_owned()),
        ),
        (WifTargetProvider::Openai, _) => Some(
            identity
                .fixed_audience
                .clone()
                .unwrap_or_else(|| OPENAI_DEFAULT_AUDIENCE.to_owned()),
        ),
        (_, "google_sts") => identity.fixed_audience.clone(),
        _ => None,
    }
}

fn anthropic_steps(
    identity: &UpstreamWifIdentityConfig,
    claims: Option<&UnverifiedJwtClaims>,
    reachability: IssuerReachability,
    aud_opt: Option<&str>,
) -> Vec<WifRegistrationStep> {
    let aud = aud_opt.unwrap_or(ANTHROPIC_DEFAULT_AUDIENCE);
    let effective_issuer = claims
        .and_then(|c| c.iss.as_deref())
        .or(identity.issuer_url.as_deref());

    match identity.kind {
        UpstreamWifIdentityKind::GcpMetadata => vec![
            WifRegistrationStep {
                title: "Step 1 · Issuer".to_owned(),
                action: "Click Connect workload → Google Cloud, then continue.".to_owned(),
                fields: Vec::new(),
                note: None,
                cli_label: None,
                cli_command: None,
                cli_expanded_by_default: false,
            },
            WifRegistrationStep {
                title: "Step 2 · Federation rules".to_owned(),
                action: "Paste these workload values into the GCP rule form:".to_owned(),
                fields: vec![
                    copy_field(
                        "GCP service account email",
                        claims
                            .and_then(|c| c.email.as_deref())
                            .or(identity.service_account.as_deref())
                            .unwrap_or("<SA_EMAIL>"),
                    ),
                    copy_field(
                        "Service account unique ID",
                        claims
                            .and_then(|c| c.sub.as_deref())
                            .unwrap_or("<21_DIGIT_GSA_SUB_ID>"),
                    ),
                    copy_field(
                        "Project ID",
                        claims
                            .and_then(|c| c.google_project_id.as_deref())
                            .map(str::to_owned)
                            .or_else(|| {
                                claims
                                    .and_then(|c| c.email.as_deref())
                                    .or(identity.service_account.as_deref())
                                    .and_then(extract_gcp_project_from_sa_email)
                            })
                            .unwrap_or_else(|| "<GCP_PROJECT_ID>".to_owned()),
                    ),
                    copy_field("Audience (optional/custom)", aud),
                ],
                note: None,
                cli_label: None,
                cli_command: None,
                cli_expanded_by_default: false,
            },
            anthropic_target_step(),
            anthropic_test_step(),
        ],
        UpstreamWifIdentityKind::K8sTokenRequest => {
            let sub = k8s_subject(identity, claims);
            let issuer_val = effective_issuer.unwrap_or("<K8S_OIDC_ISSUER_URL>");
            if reachability == IssuerReachability::Private {
                vec![
                    WifRegistrationStep {
                        title: "Step 1 · Issuer (Custom OIDC · Inline keys)".to_owned(),
                        action: "Click Connect workload → Custom OIDC, set JWKS source to Inline keys, and paste your cluster's issuer & JWKS:".to_owned(),
                        fields: vec![copy_field("Issuer URL", issuer_val)],
                        note: Some(
                            "Private cluster issuers cannot be discovered from the public internet. Paste the raw JSON output of the command below into Anthropic's Inline JWKS field."
                                .to_owned(),
                        ),
                        cli_label: Some("Fetch cluster OIDC issuer & inline JWKS".to_owned()),
                        cli_command: Some(
                            "kubectl get --raw /.well-known/openid-configuration | jq -r .issuer\nkubectl get --raw /openid/v1/jwks"
                                .to_owned(),
                        ),
                        cli_expanded_by_default: true,
                    },
                    WifRegistrationStep {
                        title: "Step 2 · Federation rules".to_owned(),
                        action: "Require exact Kubernetes ServiceAccount subject matching:".to_owned(),
                        fields: vec![
                            copy_field("Subject / subject_prefix", sub),
                            copy_field("Audience", aud),
                        ],
                        note: None,
                        cli_label: None,
                        cli_command: None,
                        cli_expanded_by_default: false,
                    },
                    anthropic_target_step(),
                    anthropic_test_step(),
                ]
            } else {
                vec![
                    WifRegistrationStep {
                        title: "Step 1 · Issuer (Kubernetes)".to_owned(),
                        action: "Click Connect workload → Kubernetes and enter the public cluster issuer URL:".to_owned(),
                        fields: vec![copy_field(
                            "Cluster issuer URL",
                            issuer_val,
                        )],
                        note: Some("Uses public OIDC discovery (`/.well-known/openid-configuration`).".to_owned()),
                        cli_label: Some("Verify cluster issuer URL with kubectl".to_owned()),
                        cli_command: Some("kubectl get --raw /.well-known/openid-configuration | jq -r .issuer".to_owned()),
                        cli_expanded_by_default: false,
                    },
                    WifRegistrationStep {
                        title: "Step 2 · Federation rules".to_owned(),
                        action: "Bind this specific Kubernetes ServiceAccount:".to_owned(),
                        fields: vec![
                            copy_field("Subject pattern (subject_prefix)", sub),
                            copy_field("Audience", aud),
                        ],
                        note: None,
                        cli_label: None,
                        cli_command: None,
                        cli_expanded_by_default: false,
                    },
                    anthropic_target_step(),
                    anthropic_test_step(),
                ]
            }
        }
        UpstreamWifIdentityKind::File => {
            let sub = claims
                .and_then(|c| c.sub.as_deref())
                .unwrap_or("<TOKEN_SUB_CLAIM>");
            let card = if is_github_issuer(effective_issuer) {
                "GitHub Actions"
            } else if is_aws_outbound_issuer(effective_issuer) {
                "AWS"
            } else if reachability == IssuerReachability::Public {
                "Kubernetes or Custom OIDC"
            } else {
                "Custom OIDC (Inline keys)"
            };
            vec![
                WifRegistrationStep {
                    title: format!("Step 1 · Issuer ({card})"),
                    action: format!("Click Connect workload → {card} and enter the token's issuer:"),
                    fields: vec![copy_field(
                        if is_aws_outbound_issuer(effective_issuer) {
                            "STS token issuer URL"
                        } else {
                            "Issuer URL"
                        },
                        effective_issuer.unwrap_or("<ISS_CLAIM_FROM_FILE_JWT>"),
                    )],
                    note: (reachability == IssuerReachability::Private).then(|| {
                        "Private issuer: select Inline keys for JWKS and paste your cluster/IdP JWKS JSON."
                            .to_owned()
                    }),
                    cli_label: None,
                    cli_command: None,
                    cli_expanded_by_default: false,
                },
                WifRegistrationStep {
                    title: "Step 2 · Federation rules".to_owned(),
                    action: "Restrict the federation rule to this exact workload subject & file audience:".to_owned(),
                    fields: vec![
                        copy_field("Subject (sub)", sub),
                        copy_field("Audience", aud),
                    ],
                    note: Some(
                        "File-source tokens carry a pre-minted `aud` claim; make sure the provider rule and Step 2 match it."
                            .to_owned(),
                    ),
                    cli_label: None,
                    cli_command: None,
                    cli_expanded_by_default: false,
                },
                anthropic_target_step(),
                anthropic_test_step(),
            ]
        }
        UpstreamWifIdentityKind::AzureImds => {
            let tenant = extract_entra_tenant_id(effective_issuer)
                .unwrap_or_else(|| "<AZURE_TENANT_ID>".to_owned());
            let sub = claims
                .and_then(|c| c.oid.as_deref().or(c.sub.as_deref()))
                .unwrap_or("<MANAGED_IDENTITY_OBJECT_ID_GUID>");
            let is_v2 = effective_issuer.is_some_and(|iss| {
                iss.contains("login.microsoftonline.com") || iss.contains("/v2.0")
            });
            let observed_aud = claims
                .and_then(|c| c.aud.first().map(String::as_str))
                .or(identity.fixed_audience.as_deref());
            let entra_aud = observed_aud.unwrap_or(if is_v2 {
                "<AZURE_APP_ID>"
            } else {
                "api://<AZURE_APP_ID>"
            });
            let app_id_uri = observed_aud.unwrap_or("api://<AZURE_APP_ID>");
            vec![
                WifRegistrationStep {
                    title: "Microsoft Entra App Registration".to_owned(),
                    action: if is_v2 {
                        "In Microsoft Entra ID, set an Application ID URI (`api://<APP_ID>`) and set `requestedAccessTokenVersion: 2` in the app manifest for v2.0 tokens."
                    } else {
                        "In Microsoft Entra ID, set an Application ID URI (`api://<APP_ID>`). Managed Identity tokens use v1.0 (`sts.windows.net`) by default unless `requestedAccessTokenVersion: 2` is set."
                    }
                    .to_owned(),
                    fields: vec![
                        copy_field("Directory (tenant) ID", tenant),
                        copy_field("Application ID URI / IMDS resource", app_id_uri),
                    ],
                    note: Some(
                        "Anthropic rules validate the App ID GUID for v2.0 tokens (`<APP_ID>`) or `api://<APP_ID>` for v1.0 tokens; enter the exact JWT `aud` claim in Bind & save → Expected audience on cc-lb."
                            .to_owned(),
                    ),
                    cli_label: None,
                    cli_command: None,
                    cli_expanded_by_default: false,
                },
                WifRegistrationStep {
                    title: "Claude Console Step 1 · Connect workload (Microsoft Entra)".to_owned(),
                    action: "Click Connect workload → Microsoft Entra, enter Directory (tenant) ID, select Token issuer, then configure Audience in Claude Console Step 2:".to_owned(),
                    fields: vec![
                        plain_field(
                            "Token issuer",
                            if is_v2 {
                                "v2.0 (login.microsoftonline.com)"
                            } else {
                                "v1 (sts.windows.net)"
                            },
                            None,
                        ),
                        copy_field(
                            "Issuer URL",
                            effective_issuer.unwrap_or(if is_v2 {
                                "https://login.microsoftonline.com/<AZURE_TENANT_ID>/v2.0"
                            } else {
                                "https://sts.windows.net/<AZURE_TENANT_ID>/"
                            }),
                        ),
                        copy_field(
                            if is_v2 {
                                "Audience (App ID GUID)"
                            } else {
                                "Audience (api://<APP_ID>)"
                            },
                            entra_aud,
                        ),
                        copy_field("Subject / Managed Identity Object ID", sub),
                    ],
                    note: Some(
                        "Match the exact 36-char GUID (`sub` / `oid`) — never a partial GUID prefix."
                            .to_owned(),
                    ),
                    cli_label: None,
                    cli_command: None,
                    cli_expanded_by_default: false,
                },
                anthropic_target_step(),
                anthropic_test_step(),
            ]
        }
        UpstreamWifIdentityKind::SpiffeSocket => {
            let sub = claims
                .and_then(|c| c.sub.as_deref())
                .or(identity.spiffe_id.as_deref())
                .unwrap_or("spiffe://<TRUST_DOMAIN>/<WORKLOAD>");
            let is_private = reachability != IssuerReachability::Public;
            vec![
                WifRegistrationStep {
                    title: "Step 1 · Issuer (Custom OIDC)".to_owned(),
                    action: "Click Connect workload → Custom OIDC and enter your SPIRE `jwt_issuer`:".to_owned(),
                    fields: vec![
                        copy_field(
                            "Issuer URL",
                            effective_issuer.unwrap_or("<SPIRE_JWT_ISSUER_HTTPS_URL>"),
                        ),
                        plain_field(
                            "JWKS source",
                            if is_private {
                                "Inline keys (paste SPIRE bundle JSON)"
                            } else {
                                "OIDC Discovery (SPIRE OIDC Discovery Provider)"
                            },
                            None,
                        ),
                    ],
                    note: Some(
                        "SPIRE Server must configure `jwt_issuer` so JWT-SVIDs include `iss` and `iat`."
                            .to_owned(),
                    ),
                    cli_label: Some("Fetch SPIRE OIDC bundle (if inline)".to_owned()),
                    cli_command: Some("spire-server bundle show -format spiffe".to_owned()),
                    cli_expanded_by_default: is_private,
                },
                WifRegistrationStep {
                    title: "Step 2 · Federation rules".to_owned(),
                    action: "Match the exact workload SPIFFE ID and audience:".to_owned(),
                    fields: vec![
                        copy_field("Subject (SPIFFE ID)", sub),
                        copy_field("Audience", aud),
                    ],
                    note: None,
                    cli_label: None,
                    cli_command: None,
                    cli_expanded_by_default: false,
                },
                anthropic_target_step(),
                anthropic_test_step(),
            ]
        }
        UpstreamWifIdentityKind::AwsSts => Vec::new(),
    }
}

fn anthropic_target_step() -> WifRegistrationStep {
    WifRegistrationStep {
        title: "Claude Console Step 3 · Target".to_owned(),
        action: "Select Existing or New service account (and Workspace if needed), then create the rule.".to_owned(),
        fields: Vec::new(),
        note: None,
        cli_label: None,
        cli_command: None,
        cli_expanded_by_default: false,
    }
}

fn anthropic_test_step() -> WifRegistrationStep {
    WifRegistrationStep {
        title: "Claude Console Step 4 · Test snippet → Next".to_owned(),
        action: "Copy Anthropic's Step 4 cURL snippet and paste it straight into Next: Bind IDs (Quick-Paste auto-fills fdrl_, org UUID, svac_, wrkspc_).".to_owned(),
        fields: Vec::new(),
        note: None,
        cli_label: None,
        cli_command: None,
        cli_expanded_by_default: false,
    }
}

fn openai_steps(
    identity: &UpstreamWifIdentityConfig,
    claims: Option<&UnverifiedJwtClaims>,
    reachability: IssuerReachability,
    aud_opt: Option<&str>,
) -> Vec<WifRegistrationStep> {
    let aud = aud_opt.unwrap_or(OPENAI_DEFAULT_AUDIENCE);
    let effective_issuer = claims
        .and_then(|c| c.iss.as_deref())
        .or(identity.issuer_url.as_deref());

    let (provider_step, sub_val, sub_note) = match identity.kind {
        UpstreamWifIdentityKind::GcpMetadata => (
            WifRegistrationStep {
                title: "Step 1 · Create workload identity provider".to_owned(),
                action: "Click Create identity provider (Provider type: OIDC) with Google's public issuer:".to_owned(),
                fields: vec![
                    copy_field("OIDC Issuer URL", "https://accounts.google.com"),
                    copy_field("Audience", aud),
                ],
                note: None,
                cli_label: None,
                cli_command: None,
                cli_expanded_by_default: false,
            },
            claims
                .and_then(|c| c.sub.as_deref())
                .unwrap_or("<21_DIGIT_GSA_NUMERIC_SUB>")
                .to_owned(),
            Some("IMPORTANT: OpenAI recommends mapping `Key: sub` (immutable 21-digit GSA ID), NOT `email`."),
        ),
        UpstreamWifIdentityKind::K8sTokenRequest => {
            let is_private = reachability == IssuerReachability::Private;
            (
                WifRegistrationStep {
                    title: "Step 1 · Create workload identity provider".to_owned(),
                    action: if is_private {
                        "Click Create identity provider (Provider type: OIDC), expand Advanced, and check Use uploaded JWKS for token verification:"
                    } else {
                        "Click Create identity provider (Provider type: OIDC) and enter your cluster issuer:"
                    }
                    .to_owned(),
                    fields: vec![
                        copy_field(
                            "OIDC Issuer URL",
                            effective_issuer.unwrap_or("<K8S_OIDC_ISSUER_URL>"),
                        ),
                        copy_field("Audience", aud),
                    ],
                    note: is_private.then(|| {
                        "Private cluster: paste the output of `kubectl get --raw /openid/v1/jwks` into `JWKS JSON` (note: mutually exclusive with Custom OIDC discovery URL)."
                            .to_owned()
                    }),
                    cli_label: Some("Fetch OIDC issuer & JWKS JSON".to_owned()),
                    cli_command: Some(
                        "kubectl get --raw /.well-known/openid-configuration | jq -r .issuer\nkubectl get --raw /openid/v1/jwks"
                            .to_owned(),
                    ),
                    cli_expanded_by_default: is_private,
                },
                k8s_subject(identity, claims),
                None,
            )
        }
        UpstreamWifIdentityKind::File => {
            let is_private = reachability == IssuerReachability::Private;
            (
                WifRegistrationStep {
                    title: "Step 1 · Create workload identity provider".to_owned(),
                    action: "Click Create identity provider (Provider type: OIDC) matching your token's `iss` and fixed `aud`:".to_owned(),
                    fields: vec![
                        copy_field(
                            "OIDC Issuer URL",
                            effective_issuer.unwrap_or("<ISS_CLAIM_FROM_FILE_JWT>"),
                        ),
                        copy_field("Audience", aud),
                    ],
                    note: is_private.then(|| {
                        "If your issuer isn't publicly reachable, open Advanced and enable `Use uploaded JWKS for token verification` → `JWKS JSON`."
                            .to_owned()
                    }),
                    cli_label: None,
                    cli_command: None,
                    cli_expanded_by_default: false,
                },
                claims
                    .and_then(|c| c.sub.as_deref())
                    .unwrap_or("<TOKEN_SUB_CLAIM>")
                    .to_owned(),
                None,
            )
        }
        UpstreamWifIdentityKind::AzureImds => {
            let entra_aud = claims
                .and_then(|c| c.aud.first().map(String::as_str))
                .or(identity.fixed_audience.as_deref())
                .unwrap_or("api://<AZURE_APP_ID>");
            (
                WifRegistrationStep {
                    title: "Step 1 · Create workload identity provider (Azure Entra ID)".to_owned(),
                    action: "Ensure Entra App Registration sets `api://<APP_ID>`, then click Create identity provider (Provider type: OIDC):".to_owned(),
                    fields: vec![
                        copy_field(
                            "OIDC Issuer URL",
                            effective_issuer.unwrap_or(
                                "https://login.microsoftonline.com/<AZURE_TENANT_ID>/v2.0",
                            ),
                        ),
                        copy_field_hint(
                            "Audience",
                            entra_aud,
                            "Must match Entra Application ID URI and cc-lb Expected audience",
                        ),
                    ],
                    note: None,
                    cli_label: None,
                    cli_command: None,
                    cli_expanded_by_default: false,
                },
                claims
                    .and_then(|c| c.sub.as_deref().or(c.oid.as_deref()))
                    .unwrap_or("<MANAGED_IDENTITY_OBJECT_ID_GUID>")
                    .to_owned(),
                None,
            )
        }
        UpstreamWifIdentityKind::SpiffeSocket => {
            let is_private = reachability != IssuerReachability::Public;
            (
                WifRegistrationStep {
                    title: "Step 1 · Create workload identity provider (SPIFFE)".to_owned(),
                    action: "Click Create identity provider (Provider type: OIDC) with your SPIRE `jwt_issuer` (use Advanced → Use uploaded JWKS for token verification if private):".to_owned(),
                    fields: vec![
                        copy_field(
                            "OIDC Issuer URL",
                            effective_issuer.unwrap_or("<SPIRE_JWT_ISSUER_HTTPS_URL>"),
                        ),
                        copy_field("Audience", aud),
                    ],
                    note: Some(
                        "OpenAI requires JWT-SVIDs with `iss`, `iat`, `sub`, `aud`, `exp`, and header `kid`."
                            .to_owned(),
                    ),
                    cli_label: Some("Fetch SPIRE JWKS JSON".to_owned()),
                    cli_command: Some("spire-server bundle show -format spiffe".to_owned()),
                    cli_expanded_by_default: is_private,
                },
                claims
                    .and_then(|c| c.sub.as_deref())
                    .or(identity.spiffe_id.as_deref())
                    .unwrap_or("spiffe://<TRUST_DOMAIN>/<WORKLOAD>")
                    .to_owned(),
                None,
            )
        }
        UpstreamWifIdentityKind::AwsSts => return Vec::new(),
    };

    vec![
        provider_step,
        WifRegistrationStep {
            title: "Step 2 · Create mapping & copy IDs → Next".to_owned(),
            action: "Open the provider → click Create mapping, choose Project & Service account (or Create a new service account in this project), then copy IDs back into cc-lb:".to_owned(),
            fields: vec![
                plain_field("Key", "sub", None),
                copy_field("Value", sub_val),
                plain_field(
                    "Bring back to cc-lb",
                    "Provider ID (`idp_...`) from Workload Identity Provider table & Service Account ID (`user-...` or `sa_...`) from Project settings → Members / Service accounts",
                    None,
                ),
            ],
            note: sub_note.map(str::to_owned),
            cli_label: None,
            cli_command: None,
            cli_expanded_by_default: false,
        },
    ]
}

fn google_sts_steps(
    provider: WifTargetProvider,
    identity: &UpstreamWifIdentityConfig,
    claims: Option<&UnverifiedJwtClaims>,
    reachability: IssuerReachability,
) -> Vec<WifRegistrationStep> {
    let is_gemini = provider == WifTargetProvider::Gemini;
    let role = if is_gemini {
        "roles/serviceusage.serviceUsageConsumer"
    } else {
        "roles/aiplatform.user"
    };
    let effective_issuer = claims
        .and_then(|c| c.iss.as_deref())
        .or(identity.issuer_url.as_deref());

    match identity.kind {
        UpstreamWifIdentityKind::AwsSts => vec![
            WifRegistrationStep {
                title: "Add AWS provider to Workload Identity Pool".to_owned(),
                action: "Create pool (or Add provider to pool) → Select a provider: `AWS`:".to_owned(),
                fields: vec![
                    copy_field("AWS account ID", "<AWS_12_DIGIT_ACCOUNT_ID>"),
                    plain_field("Google 1 (attribute mapping)", "google.subject = assertion.arn", Some("Keep AWS 2 (`attribute.aws_role`) default mapping")),
                ],
                note: None,
                cli_label: Some("Or run gcloud CLI (create Pool + AWS provider)".to_owned()),
                cli_command: Some(
                    "gcloud iam workload-identity-pools providers create-aws \"<PROVIDER_ID>\" \\\n  --project=\"<PROJECT_ID>\" --location=\"global\" \\\n  --workload-identity-pool=\"<POOL_ID>\" \\\n  --account-id=\"<AWS_12_DIGIT_ACCOUNT_ID>\""
                        .to_owned(),
                ),
                cli_expanded_by_default: false,
            },
            WifRegistrationStep {
                title: "Grant IAM role & copy provider path → Next".to_owned(),
                action: format!(
                    "Grant access using federated identities (Recommended) for `{role}`{}, or use Service account impersonation, then copy the provider resource:",
                    if is_gemini {
                        " and enable `generativelanguage.googleapis.com`"
                    } else {
                        ""
                    }
                ),
                fields: vec![copy_field(
                    "Provider resource template",
                    "//iam.googleapis.com/projects/<PROJECT_NUMBER>/locations/global/workloadIdentityPools/<POOL_ID>/providers/<PROVIDER_ID>",
                )],
                note: None,
                cli_label: Some("Or run gcloud CLI (grant AWS role access)".to_owned()),
                cli_command: Some(format!(
                    "gcloud projects add-iam-policy-binding \"<PROJECT_ID>\" \\\n  --role=\"{role}\" \\\n  --member=\"principalSet://iam.googleapis.com/projects/<PROJECT_NUMBER>/locations/global/workloadIdentityPools/<POOL_ID>/attribute.aws_role/arn:aws:sts::<AWS_ACCOUNT_ID>:assumed-role/<ROLE_NAME>\""
                )),
                cli_expanded_by_default: false,
            },
        ],
        UpstreamWifIdentityKind::AzureImds => {
            let entra_aud = claims
                .and_then(|c| c.aud.first().map(String::as_str))
                .or(identity.fixed_audience.as_deref())
                .unwrap_or("api://<AZURE_APP_ID>");
            let issuer_val = effective_issuer
                .unwrap_or("https://sts.windows.net/<AZURE_TENANT_ID>/");
            let sub = claims
                .and_then(|c| c.sub.as_deref().or(c.oid.as_deref()))
                .unwrap_or("<MANAGED_IDENTITY_OBJECT_ID_GUID>");
            vec![
                WifRegistrationStep {
                    title: "Add Entra OIDC provider with Allowed audiences".to_owned(),
                    action: "Add a provider to pool → Select a provider: `OpenID Connect (OIDC)`, choose `Allowed audiences`, and configure mappings:".to_owned(),
                    fields: vec![
                        copy_field("Issuer (URL)", issuer_val),
                        copy_field_hint(
                            "Audiences → Audience 1",
                            entra_aud,
                            "Must also be entered in Bind & save → Expected audience on cc-lb",
                        ),
                        plain_field("Configure provider attributes (Google 1 / OIDC 1)", "google.subject = assertion.sub", None),
                    ],
                    note: Some(
                        "Entra IMDS tokens carry `aud = api://<APP_ID>`. cc-lb still sends `//iam.googleapis.com/...` to sts.googleapis.com while verifying the IMDS token against Expected audience."
                            .to_owned(),
                    ),
                    cli_label: Some("Or run gcloud CLI (create Entra OIDC provider)".to_owned()),
                    cli_command: Some(format!(
                        "gcloud iam workload-identity-pools providers create-oidc \"<PROVIDER_ID>\" \\\n  --project=\"<PROJECT_ID>\" --location=\"global\" \\\n  --workload-identity-pool=\"<POOL_ID>\" \\\n  --issuer-uri=\"{issuer_val}\" \\\n  --allowed-audiences=\"{entra_aud}\" \\\n  --attribute-mapping=\"google.subject=assertion.sub\""
                    )),
                    cli_expanded_by_default: false,
                },
                google_sts_grant_step(provider, sub),
            ]
        }
        UpstreamWifIdentityKind::K8sTokenRequest | UpstreamWifIdentityKind::SpiffeSocket => {
            let is_private = reachability == IssuerReachability::Private
                || (identity.kind == UpstreamWifIdentityKind::SpiffeSocket
                    && reachability == IssuerReachability::Unknown);
            let sub = if identity.kind == UpstreamWifIdentityKind::K8sTokenRequest {
                k8s_subject(identity, claims)
            } else {
                claims
                    .and_then(|c| c.sub.as_deref())
                    .or(identity.spiffe_id.as_deref())
                    .unwrap_or("spiffe://<TRUST_DOMAIN>/<WORKLOAD>")
                    .to_owned()
            };
            let issuer_val = effective_issuer.unwrap_or(
                if identity.kind == UpstreamWifIdentityKind::K8sTokenRequest {
                    "<K8S_OIDC_ISSUER_URL>"
                } else {
                    "<SPIRE_JWT_ISSUER_HTTPS_URL>"
                },
            );
            let export_cmd = if identity.kind == UpstreamWifIdentityKind::K8sTokenRequest {
                "kubectl get --raw /openid/v1/jwks > cluster-jwks.json"
            } else {
                "spire-server bundle show -format spiffe > cluster-jwks.json"
            };
            let cli_cmd = if is_private {
                format!(
                    "# 1. Export cluster/SPIRE JWKS JSON (upload via Console `JWK file (JSON)` → Browse, max 80kB, or pass --jwk-json-path):\n{export_cmd}\ngcloud iam workload-identity-pools providers create-oidc \"<PROVIDER_ID>\" \\\n  --project=\"<PROJECT_ID>\" --location=\"global\" \\\n  --workload-identity-pool=\"<POOL_ID>\" \\\n  --issuer-uri=\"{issuer_val}\" \\\n  --jwk-json-path=\"cluster-jwks.json\" \\\n  --attribute-mapping=\"google.subject=assertion.sub\""
                )
            } else {
                format!(
                    "gcloud iam workload-identity-pools providers create-oidc \"<PROVIDER_ID>\" \\\n  --project=\"<PROJECT_ID>\" --location=\"global\" \\\n  --workload-identity-pool=\"<POOL_ID>\" \\\n  --issuer-uri=\"{issuer_val}\" \\\n  --attribute-mapping=\"google.subject=assertion.sub\""
                )
            };
            vec![
                WifRegistrationStep {
                    title: if is_private {
                        "Add OIDC provider & upload JWK file (JSON)"
                    } else {
                        "Add OpenID Connect (OIDC) provider"
                    }
                    .to_owned(),
                    action: if is_private {
                        "Add a provider to pool → Select a provider: `OpenID Connect (OIDC)`, upload your static JWKS under `JWK file (JSON)` → Browse (max 80kB), or run the gcloud CLI:"
                    } else {
                        "Add a provider to pool → Select a provider: `OpenID Connect (OIDC)` with `Default audience`:"
                    }
                    .to_owned(),
                    fields: {
                        let mut f = vec![copy_field("Issuer (URL)", issuer_val)];
                        if is_private {
                            f.push(plain_field(
                                "JWK file (JSON)",
                                "Browse & upload exported JWKS JSON (max 80kB)",
                                None,
                            ));
                        }
                        f.push(plain_field(
                            "Audiences",
                            "Default audience (//iam.googleapis.com/...)",
                            None,
                        ));
                        f.push(plain_field(
                            "Configure provider attributes (Google 1 / OIDC 1)",
                            "google.subject = assertion.sub",
                            None,
                        ));
                        f
                    },
                    note: is_private.then(|| {
                        "Re-upload in Console (`JWK file (JSON)`) or re-run `gcloud iam workload-identity-pools providers update-oidc --jwk-json-path=...` when keys rotate."
                            .to_owned()
                    }),
                    cli_label: Some(if is_private {
                        "Export JWKS JSON & optional gcloud CLI (--jwk-json-path)"
                    } else {
                        "Or run gcloud CLI (create OIDC provider)"
                    }
                    .to_owned()),
                    cli_command: Some(cli_cmd),
                    cli_expanded_by_default: is_private,
                },
                google_sts_grant_step(provider, &sub),
            ]
        }
        UpstreamWifIdentityKind::File | UpstreamWifIdentityKind::GcpMetadata => {
            let issuer_val = effective_issuer.unwrap_or(
                if identity.kind == UpstreamWifIdentityKind::GcpMetadata {
                    "https://accounts.google.com"
                } else {
                    "<ISS_CLAIM_FROM_FILE_JWT>"
                },
            );
            let sub = claims
                .and_then(|c| c.sub.as_deref())
                .unwrap_or("<TOKEN_SUB_CLAIM>");
            let fixed_aud_note = identity.fixed_audience.as_deref().map(|a| {
                format!(
                    "Fixed `aud = {a}`: select `Allowed audiences` → `Audience 1 = {a}` and enter the same `{a}` in Bind & save → Expected audience."
                )
            });
            vec![
                WifRegistrationStep {
                    title: "Add OpenID Connect (OIDC) provider".to_owned(),
                    action: "Add a provider to pool → Select a provider: `OpenID Connect (OIDC)` (upload `JWK file (JSON)` if the issuer isn't public):".to_owned(),
                    fields: vec![
                        copy_field("Issuer (URL)", issuer_val),
                        plain_field(
                            "Audiences",
                            identity
                                .fixed_audience
                                .as_deref()
                                .unwrap_or("Default audience (//iam.googleapis.com/...)"),
                            None,
                        ),
                        plain_field("Configure provider attributes (Google 1 / OIDC 1)", "google.subject = assertion.sub", None),
                    ],
                    note: fixed_aud_note,
                    cli_label: Some("Or run gcloud CLI (create OIDC provider)".to_owned()),
                    cli_command: Some(format!(
                        "gcloud iam workload-identity-pools providers create-oidc \"<PROVIDER_ID>\" \\\n  --project=\"<PROJECT_ID>\" --location=\"global\" \\\n  --workload-identity-pool=\"<POOL_ID>\" \\\n  --issuer-uri=\"{issuer_val}\" \\\n  --attribute-mapping=\"google.subject=assertion.sub\""
                    )),
                    cli_expanded_by_default: reachability == IssuerReachability::Private,
                },
                google_sts_grant_step(provider, sub),
            ]
        }
    }
}

fn google_sts_grant_step(provider: WifTargetProvider, subject: &str) -> WifRegistrationStep {
    let is_gemini = provider == WifTargetProvider::Gemini;
    let role = if is_gemini {
        "roles/serviceusage.serviceUsageConsumer"
    } else {
        "roles/aiplatform.user"
    };
    let extra = if is_gemini {
        " and enable `generativelanguage.googleapis.com` on your quota project"
    } else {
        ""
    };
    WifRegistrationStep {
        title: "Grant access & copy provider resource → Next".to_owned(),
        action: format!(
            "On the Pool → `Grant access` → choose `Grant access using federated identities (Recommended)` with `{role}`{extra} (or `Grant access using service account impersonation`):"
        ),
        fields: vec![
            copy_field(
                "IAM principal (Pool Subject attribute value)",
                subject,
            ),
            copy_field(
                "Provider resource template",
                "//iam.googleapis.com/projects/<PROJECT_NUMBER>/locations/global/workloadIdentityPools/<POOL_ID>/providers/<PROVIDER_ID>",
            ),
        ],
        note: is_gemini.then(|| {
            "Set Quota project ID in Bind & save so cc-lb sends `x-goog-user-project` on Gemini API requests."
                .to_owned()
        }),
        cli_label: Some("Or run gcloud CLI (Direct federated identity IAM binding)".to_owned()),
        cli_command: Some(format!(
            "gcloud projects add-iam-policy-binding \"<PROJECT_ID>\" \\\n  --role=\"{role}\" \\\n  --member=\"principal://iam.googleapis.com/projects/<PROJECT_NUMBER>/locations/global/workloadIdentityPools/<POOL_ID>/subject/{subject}\""
        )),
        cli_expanded_by_default: false,
    }
}

fn google_direct_steps(
    provider: WifTargetProvider,
    identity: &UpstreamWifIdentityConfig,
    claims: Option<&UnverifiedJwtClaims>,
) -> Vec<WifRegistrationStep> {
    let is_gemini = provider == WifTargetProvider::Gemini;
    let role = if is_gemini {
        "roles/serviceusage.serviceUsageConsumer"
    } else {
        "roles/aiplatform.user"
    };
    let role_label = if is_gemini {
        "roles/serviceusage.serviceUsageConsumer (Service Usage Consumer)"
    } else {
        "roles/aiplatform.user (Vertex AI User)"
    };
    let sa = claims
        .and_then(|c| c.email.as_deref())
        .or(identity.service_account.as_deref())
        .unwrap_or("default");
    vec![
        WifRegistrationStep {
            title: format!("Grant `{role}`"),
            action: format!(
                "No Workload Identity Pool needed — grant `{role}` on the target GCP project{} to your attached identity:",
                if is_gemini {
                    " (and enable `generativelanguage.googleapis.com`)"
                } else {
                    ""
                }
            ),
            fields: vec![
                copy_field("Attached service account / identity", sa),
                plain_field("Required role", role_label, None),
            ],
            note: Some(
                if is_gemini {
                    "On Compute Engine VMs, ensure instance OAuth scopes include `https://www.googleapis.com/auth/generative-language.retriever` or `https://www.googleapis.com/auth/cloud-platform`."
                } else {
                    "On Compute Engine VMs, ensure instance OAuth scopes include `https://www.googleapis.com/auth/cloud-platform` (not read-only defaults)."
                }
                .to_owned(),
            ),
            cli_label: Some("Show gcloud CLI (GKE Direct / GSA / GCE)".to_owned()),
            cli_command: Some(format!(
                "# GKE Direct KSA binding:\ngcloud projects add-iam-policy-binding \"<PROJECT_ID>\" \\\n  --role=\"{role}\" \\\n  --member=\"principal://iam.googleapis.com/projects/<PROJECT_NUMBER>/locations/global/workloadIdentityPools/<PROJECT_ID>.svc.id.goog/subject/ns/<K8S_NS>/sa/<K8S_SA>\"\n\n# Or attached Google Service Account (GKE GSA / GCE / Cloud Run):\ngcloud projects add-iam-policy-binding \"<PROJECT_ID>\" \\\n  --role=\"{role}\" \\\n  --member=\"serviceAccount:{sa}\""
            )),
            cli_expanded_by_default: false,
        },
        WifRegistrationStep {
            title: "Continue to cc-lb configuration".to_owned(),
            action: "Click Next: Bind IDs and confirm optional Project / Quota Project ID.".to_owned(),
            fields: Vec::new(),
            note: None,
            cli_label: None,
            cli_command: None,
            cli_expanded_by_default: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn id_for(kind: UpstreamWifIdentityKind, private: bool) -> UpstreamWifIdentityConfig {
        UpstreamWifIdentityConfig {
            id: format!("{}-id", kind.as_str()),
            label: Some(kind.as_str().to_owned()),
            kind,
            allowed_providers: Vec::new(),
            fixed_audience: None,
            issuer_url: match kind {
                UpstreamWifIdentityKind::K8sTokenRequest => Some(if private {
                    "https://kubernetes.default.svc.cluster.local".to_owned()
                } else {
                    "https://oidc.eks.us-east-1.amazonaws.com/id/DEMO".to_owned()
                }),
                UpstreamWifIdentityKind::AzureImds => {
                    Some("https://login.microsoftonline.com/tenant-1/v2.0".to_owned())
                }
                UpstreamWifIdentityKind::SpiffeSocket => Some(if private {
                    "https://spire.mesh.local".to_owned()
                } else {
                    "https://oidc.spire.example.com".to_owned()
                }),
                _ => None,
            },
            jwks_public_hint: if private { Some(false) } else { None },
            path: (kind == UpstreamWifIdentityKind::File)
                .then(|| PathBuf::from("/var/run/secrets/wif/token")),
            namespace: (kind == UpstreamWifIdentityKind::K8sTokenRequest)
                .then(|| "cc-lb".to_owned()),
            service_account: match kind {
                UpstreamWifIdentityKind::K8sTokenRequest => Some("proxy".to_owned()),
                UpstreamWifIdentityKind::GcpMetadata => Some("default".to_owned()),
                _ => None,
            },
            expiration_seconds: None,
            region: None,
            client_id: None,
            object_id: None,
            msi_res_id: None,
            spiffe_id: (kind == UpstreamWifIdentityKind::SpiffeSocket)
                .then(|| "spiffe://mesh.example/ns/cc-lb/sa/proxy".to_owned()),
            socket_path: (kind == UpstreamWifIdentityKind::SpiffeSocket)
                .then(|| PathBuf::from("/run/spire/agent.sock")),
        }
    }

    #[test]
    fn all_24_provider_stage1_cells_match_official_wif_contracts() {
        let kinds = [
            UpstreamWifIdentityKind::GcpMetadata,
            UpstreamWifIdentityKind::K8sTokenRequest,
            UpstreamWifIdentityKind::File,
            UpstreamWifIdentityKind::AwsSts,
            UpstreamWifIdentityKind::AzureImds,
            UpstreamWifIdentityKind::SpiffeSocket,
        ];
        let providers = [
            (WifTargetProvider::Anthropic, "anthropic_rfc7523"),
            (WifTargetProvider::Openai, "openai_rfc8693"),
            (WifTargetProvider::Vertex, "google_sts"),
            (WifTargetProvider::Vertex, "google_direct_metadata"),
        ];

        for kind in kinds {
            let ident = id_for(kind, false);
            for (provider, ex) in providers {
                let res = build_inspect_response(
                    &ident,
                    provider,
                    ex,
                    true,
                    None,
                    None,
                    if kind == UpstreamWifIdentityKind::K8sTokenRequest {
                        IssuerReachability::Public
                    } else if kind == UpstreamWifIdentityKind::SpiffeSocket {
                        IssuerReachability::Private
                    } else {
                        IssuerReachability::Unknown
                    },
                );
                let expected_compatible = match (kind, ex) {
                    (UpstreamWifIdentityKind::AwsSts, "anthropic_rfc7523" | "openai_rfc8693") => {
                        false
                    }
                    (k, "google_direct_metadata") => k == UpstreamWifIdentityKind::GcpMetadata,
                    _ => true,
                };
                assert_eq!(
                    res.compatible,
                    expected_compatible,
                    "cell ({}, {ex})",
                    kind.as_str()
                );
                if expected_compatible {
                    assert!(
                        !res.registration_steps.is_empty(),
                        "compatible cell ({}, {ex}) must emit registration steps",
                        kind.as_str()
                    );
                } else {
                    assert!(res.incompatibility_reason.is_some());
                    assert!(res.recommended_alternative.is_some());
                }
            }
        }
    }

    #[test]
    fn private_k8s_and_entra_emit_specific_guidance_and_auto_expanded_cli() {
        let priv_k8s = id_for(UpstreamWifIdentityKind::K8sTokenRequest, true);
        let ant_priv = build_inspect_response(
            &priv_k8s,
            WifTargetProvider::Anthropic,
            "anthropic_rfc7523",
            false,
            Some("no cluster".to_owned()),
            None,
            IssuerReachability::Private,
        );
        assert!(ant_priv.compatible);
        assert!(ant_priv.registration_steps[0].cli_expanded_by_default);
        assert!(ant_priv.registration_steps[0].title.contains("Inline keys"));

        let gcp_priv = build_inspect_response(
            &priv_k8s,
            WifTargetProvider::Vertex,
            "google_sts",
            false,
            None,
            None,
            IssuerReachability::Private,
        );
        assert!(gcp_priv.registration_steps[0].cli_expanded_by_default);
        let gcp_priv_json = serde_json::to_string(&gcp_priv).unwrap();
        assert!(gcp_priv_json.contains("JWK file (JSON)"));
        assert!(gcp_priv_json.contains("--jwk-json-path"));
        assert!(!gcp_priv_json.contains("not available in GCP Console UI"));

        // Anthropic Entra v2.0 (login.microsoftonline.com) uses bare <AZURE_APP_ID>, whereas v1 uses api://<AZURE_APP_ID>.
        let azure = id_for(UpstreamWifIdentityKind::AzureImds, false);
        let ant_entra_v2 = build_inspect_response(
            &azure,
            WifTargetProvider::Anthropic,
            "anthropic_rfc7523",
            true,
            None,
            None,
            IssuerReachability::Public,
        );
        let ant_v2_json = serde_json::to_string(&ant_entra_v2).unwrap();
        assert!(ant_v2_json.contains("v2.0 (login.microsoftonline.com)"));
        assert!(ant_v2_json.contains("\"<AZURE_APP_ID>\""));

        let mut azure_v1 = azure.clone();
        azure_v1.issuer_url = Some("https://sts.windows.net/tenant-1/".to_owned());
        let ant_entra_v1 = build_inspect_response(
            &azure_v1,
            WifTargetProvider::Anthropic,
            "anthropic_rfc7523",
            true,
            None,
            None,
            IssuerReachability::Public,
        );
        let ant_v1_json = serde_json::to_string(&ant_entra_v1).unwrap();
        assert!(ant_v1_json.contains("v1 (sts.windows.net)"));
        assert!(ant_v1_json.contains("\"api://<AZURE_APP_ID>\""));

        // OpenAI steps reflect live Console labels (idp_..., Create identity provider, Create mapping) and never wip_.
        let oai_azure = build_inspect_response(
            &azure,
            WifTargetProvider::Openai,
            "openai_rfc8693",
            true,
            None,
            None,
            IssuerReachability::Public,
        );
        let oai_json = serde_json::to_string(&oai_azure).unwrap();
        assert!(oai_json.contains("idp_..."));
        assert!(oai_json.contains("Create identity provider"));
        assert!(!oai_json.contains("wip_"));

        let azure_sts = build_inspect_response(
            &azure,
            WifTargetProvider::Vertex,
            "google_sts",
            true,
            None,
            None,
            IssuerReachability::Public,
        );
        assert!(azure_sts.requires_custom_audience);
        assert!(
            azure_sts.registration_steps[0]
                .fields
                .iter()
                .any(|f| f.label.contains("Audiences → Audience 1"))
        );
    }

    #[test]
    fn gcp_metadata_anthropic_project_id_resolution_priority() {
        let gcp_default = id_for(UpstreamWifIdentityKind::GcpMetadata, false);
        let project_field_value =
            |ident: &UpstreamWifIdentityConfig, claims: Option<&UnverifiedJwtClaims>| -> String {
                let res = build_inspect_response(
                    ident,
                    WifTargetProvider::Anthropic,
                    "anthropic_rfc7523",
                    true,
                    None,
                    claims,
                    IssuerReachability::Public,
                );
                res.registration_steps[1]
                    .fields
                    .iter()
                    .find(|f| f.label == "Project ID")
                    .expect("Project ID field")
                    .value
                    .clone()
            };

        let mut claims_with_proj = UnverifiedJwtClaims {
            iss: Some("https://accounts.google.com".to_owned()),
            sub: Some("115578305323101920801".to_owned()),
            aud: vec!["https://api.anthropic.com".to_owned()],
            email: Some("cc-lb-wif@runbear.iam.gserviceaccount.com".to_owned()),
            exp: None,
            iat: None,
            azp: None,
            appid: None,
            oid: None,
            google_project_id: Some("runbear-local".to_owned()),
            k8s_namespace: None,
            k8s_service_account: None,
        };
        assert_eq!(
            project_field_value(&gcp_default, Some(&claims_with_proj)),
            "runbear-local"
        );

        claims_with_proj.google_project_id = None;
        assert_eq!(
            project_field_value(&gcp_default, Some(&claims_with_proj)),
            "runbear"
        );

        claims_with_proj.email = Some("12345-compute@developer.gserviceaccount.com".to_owned());
        assert_eq!(
            project_field_value(&gcp_default, Some(&claims_with_proj)),
            "<GCP_PROJECT_ID>"
        );

        let mut gcp_with_sa = gcp_default;
        gcp_with_sa.service_account = Some("cc-lb-wif@runbear.iam.gserviceaccount.com".to_owned());
        assert_eq!(project_field_value(&gcp_with_sa, None), "runbear");
    }

    #[test]
    fn gemini_direct_guide_uses_service_usage_role_and_bind_labels() {
        let gcp_default = id_for(UpstreamWifIdentityKind::GcpMetadata, false);
        let res = build_inspect_response(
            &gcp_default,
            WifTargetProvider::Gemini,
            "google_direct_metadata",
            true,
            None,
            None,
            IssuerReachability::Public,
        );
        let dumped = serde_json::to_string(&res).unwrap();
        assert!(dumped.contains("roles/serviceusage.serviceUsageConsumer"));
        assert!(dumped.contains("generativelanguage.googleapis.com"));
        assert!(!dumped.contains("roles/aiplatform.user"));
        assert!(dumped.contains("Next: Bind IDs"));

        let k8s = id_for(UpstreamWifIdentityKind::K8sTokenRequest, false);
        let sts_gemini = build_inspect_response(
            &k8s,
            WifTargetProvider::Gemini,
            "google_sts",
            true,
            None,
            None,
            IssuerReachability::Private,
        );
        let sts_dumped = serde_json::to_string(&sts_gemini).unwrap();
        assert!(sts_dumped.contains("roles/serviceusage.serviceUsageConsumer"));
        assert!(sts_dumped.contains("Bind & save"));
        assert!(!sts_dumped.contains("roles/aiplatform.user"));
    }
}
