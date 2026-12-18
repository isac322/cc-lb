use cc_lb_storage_api::{WifPrincipal, WifPrincipalIdentity};

use super::client::AnthropicOrgApi;
use super::org_probe::{OrgApiError, parse};
use super::probe::{ProbeAuth, echoes_key, scrubbed};
use super::workspace_id::validate_workspace_id;

pub const WIF_REPORT_SCOPE_HINT: &str =
    "Grant org:admin on the Anthropic federation rule to collect reported usage.";

impl AnthropicOrgApi {
    /// Refresh the fields granted by the token. An unavailable identity
    /// endpoint must not hide the scope or prevent usage reporting.
    pub async fn refresh_wif_principal(
        &self,
        token: &str,
        service_account_id: &str,
        workspace_id: Option<&str>,
        principal: &mut WifPrincipal,
    ) {
        if !principal.has_org_admin() {
            return;
        }
        let (service_account, organization, workspace) = tokio::join!(
            async {
                if !valid_id(service_account_id, "svac_") {
                    return None;
                }
                let path = format!("v1/organizations/service_accounts/{service_account_id}");
                self.wif_identity(token, &path)
                    .await
                    .ok()
                    .filter(|identity| identity.id == service_account_id)
            },
            async { self.wif_identity(token, "v1/organizations/me").await.ok() },
            async {
                let id = workspace_id.filter(|id| validate_workspace_id(id))?;
                let path = format!("v1/organizations/workspaces/{id}");
                self.wif_identity(token, &path)
                    .await
                    .ok()
                    .filter(|identity| identity.id == id)
            },
        );
        if let Some(service_account) = service_account {
            principal.service_account = Some(service_account);
        }
        if let Some(organization) = organization {
            principal.organization = Some(organization);
        }
        if let Some(workspace) = workspace {
            principal.workspace = Some(workspace);
        }
    }

    async fn wif_identity(
        &self,
        token: &str,
        path: &str,
    ) -> Result<WifPrincipalIdentity, OrgApiError> {
        let body = self
            .org_get_authenticated(ProbeAuth::Bearer(token), path, &[])
            .await?;
        let mut identity: WifPrincipalIdentity = parse(&body)?;
        if !valid_id(&identity.id, "") || echoes_key(token, &identity.id) {
            return Err(OrgApiError::Malformed);
        }
        identity.name = scrubbed(token, &identity.name);
        if let Some(role) = &mut identity.organization_role {
            *role = scrubbed(token, role);
        }
        Ok(identity)
    }
}

fn valid_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix)
        .is_some_and(|suffix| !suffix.is_empty())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}
