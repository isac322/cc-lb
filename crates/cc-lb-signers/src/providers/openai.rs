use cc_lb_upstream::{ShapedRequest, SignerError};
use http::header::AUTHORIZATION;

use crate::composable::{ProviderHeaderPolicy, ResolvedCredential};

#[derive(Clone, Copy, Debug, Default)]
pub struct OpenaiHeaderPolicy;

impl ProviderHeaderPolicy for OpenaiHeaderPolicy {
    fn apply_headers(
        &self,
        shaped: &mut ShapedRequest,
        credential: ResolvedCredential,
    ) -> Result<(), SignerError> {
        shaped
            .headers_mut()
            .insert(AUTHORIZATION, credential.header_value);
        Ok(())
    }
}
