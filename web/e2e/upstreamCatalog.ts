import type { UpstreamCatalog } from '../src/lib/api';

export const catalogWithoutWif: UpstreamCatalog = {
  wif_runtime: {
    enabled: false,
    file_roots_configured: false,
    k8s_token_request_enabled: false,
    cloud_metadata_enabled: false,
    spiffe_socket_enabled: false,
    preflight_supported: false,
    identities: [],
  },
  kinds: [],
};
