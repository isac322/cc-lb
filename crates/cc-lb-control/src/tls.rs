use hyper_rustls::{HttpsConnectorBuilder, builderstates::WantsSchemes};

/// HTTPS connector builder that trusts the bundled webpki roots and names the
/// workspace's rustls provider explicitly instead of relying on the
/// process-default provider.
pub(crate) fn webpki_connector_builder() -> HttpsConnectorBuilder<WantsSchemes> {
    HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
        .expect("the aws-lc-rs provider supports rustls' default protocol versions")
}
