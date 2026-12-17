use cc_lb_oauth_protocol::XAI_GROK_CLIENT_VERSION;
use cc_lb_upstream::{ShapedRequest, SignerError};
use http::header::{AUTHORIZATION, HeaderValue};

use crate::composable::{ProviderHeaderPolicy, ResolvedCredential};

#[derive(Clone, Copy, Debug, Default)]
pub struct XaiHeaderPolicy {
    pub default_client_version: bool,
}

impl ProviderHeaderPolicy for XaiHeaderPolicy {
    fn apply_headers(
        &self,
        shaped: &mut ShapedRequest,
        credential: ResolvedCredential,
    ) -> Result<(), SignerError> {
        let headers = shaped.headers_mut();
        headers.insert(AUTHORIZATION, credential.header_value);
        if self.default_client_version
            && let http::header::Entry::Vacant(entry) = headers.entry("x-grok-client-version")
        {
            entry.insert(HeaderValue::from_static(XAI_GROK_CLIENT_VERSION));
        }
        Ok(())
    }
}
