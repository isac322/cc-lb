import {
  QueryClient,
  QueryClientProvider,
  type UseQueryResult,
} from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import {
  ApiError,
  type FederationExternalIdentity,
  type FederationIssuer,
  type FederationRule,
  type FederationSigningKey,
} from '../lib/api';
import * as queries from '../lib/queries';
import {
  failedQuery,
  pendingQuery,
  successQuery,
} from '../lib/test-utils/hook-results';
import {
  createSdkTestAgent,
  createSdkUser,
  focusSdk,
} from '../lib/test-utils/ui-sdk';
import { type FederationTab, Route } from './federation';

const routeMocks = vi.hoisted(() => ({
  navigate: vi.fn(),
  search: {} as { tab?: FederationTab },
}));

vi.mock('@tanstack/react-router', async () => {
  const actual = await vi.importActual('@tanstack/react-router');
  return {
    ...actual,
    Link: ({
      children,
      to,
      search,
      ...rest
    }: {
      children: React.ReactNode;
      to: string;
      search?: Record<string, string>;
      [key: string]: unknown;
    }) => (
      <a
        href={search ? `${to}?${new URLSearchParams(search).toString()}` : to}
        {...rest}
      >
        {children}
      </a>
    ),
    useNavigate: () => routeMocks.navigate,
  };
});

vi.mock('../lib/queries', async () => {
  const actual = await vi.importActual<typeof queries>('../lib/queries');
  return {
    ...actual,
    useFederationIssuers: vi.fn(),
    useFederationRules: vi.fn(),
    useFederationIdentities: vi.fn(),
    useFederationSigningKeys: vi.fn(),
    usePrincipals: vi.fn(),
    usePrincipalNameMap: vi.fn(),
    useUpstreams: vi.fn(),
    useStatus: vi.fn(),
    useCreateFederationIssuer: vi.fn(),
    useUpdateFederationIssuer: vi.fn(),
    useDeleteFederationIssuer: vi.fn(),
    useCreateFederationRule: vi.fn(),
    useUpdateFederationRule: vi.fn(),
    useDeleteFederationRule: vi.fn(),
    useUnlinkFederationIdentity: vi.fn(),
    useRotateFederationSigningKey: vi.fn(),
    useRetireFederationSigningKey: vi.fn(),
  };
});

const queryClient = new QueryClient({
  defaultOptions: { queries: { retry: false } },
});

const Component = Route.options.component as React.ComponentType;

function renderPage() {
  Object.assign(Route, { useSearch: () => routeMocks.search });
  return render(
    <QueryClientProvider client={queryClient}>
      <Component />
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  routeMocks.search = {};
  queryClient.clear();
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: {
      principals: [
        {
          id: '00000000-0000-4000-8000-000000000001',
          name: 'alice',
          kind: 'human',
          enabled: true,
          revision: 1,
          allowed_models: [],
          allowed_upstreams: [],
          default_limits: [],
        },
      ],
    },
    isLoading: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.usePrincipalNameMap).mockReturnValue(
    new Map([['00000000-0000-4000-8000-000000000001', 'alice']]),
  );
  vi.mocked(queries.useUpstreams).mockReturnValue({
    data: { upstreams: [] },
    isLoading: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useStatus).mockReturnValue({
    data: { uptime_secs: 120 },
    isLoading: false,
  } as never);

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [] },
    isLoading: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [] },
    isLoading: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationIdentities).mockReturnValue({
    data: { identities: [] },
    isLoading: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationSigningKeys).mockReturnValue({
    data: { signing_keys: [] },
    isLoading: false,
    refetch: vi.fn(),
  } as never);

  const idle = { mutate: vi.fn(), mutateAsync: vi.fn(), isPending: false };
  vi.mocked(queries.useCreateFederationIssuer).mockReturnValue(idle as never);
  vi.mocked(queries.useUpdateFederationIssuer).mockReturnValue(idle as never);
  vi.mocked(queries.useDeleteFederationIssuer).mockReturnValue(idle as never);
  vi.mocked(queries.useCreateFederationRule).mockReturnValue(idle as never);
  vi.mocked(queries.useUpdateFederationRule).mockReturnValue(idle as never);
  vi.mocked(queries.useDeleteFederationRule).mockReturnValue(idle as never);
  vi.mocked(queries.useUnlinkFederationIdentity).mockReturnValue(idle as never);
  vi.mocked(queries.useRotateFederationSigningKey).mockReturnValue(
    idle as never,
  );
  vi.mocked(queries.useRetireFederationSigningKey).mockReturnValue(
    idle as never,
  );
});

afterEach(() => {
  cleanup();
});

test('renders empty states cleanly when federation is unconfigured', () => {
  renderPage();

  expect(screen.getByText('No OIDC issuers configured')).toBeDefined();
  fireEvent.click(screen.getByRole('button', { name: /Signing keys/i }));
  expect(
    screen.getByText('No federated signing keys minted yet'),
  ).toBeDefined();
  // Can still add an issuer or return to issuer setup from the rail when 0 issuers exist
  expect(screen.getByRole('button', { name: 'Add issuer' })).toBeDefined();
  fireEvent.click(
    screen.getByRole('button', { name: 'Issuer setup (0 configured)' }),
  );
  expect(screen.getByText('No OIDC issuers configured')).toBeDefined();
});

test('renders populated federation tables and submits create issuer modal', async () => {
  const createMutateAsync = vi.fn().mockResolvedValue({
    id: 'fdis_new',
    name: 'Okta',
    issuer_url: 'https://example.okta.com',
    audiences: ['cc-lb'],
    enabled: true,
    seeded_by_config: false,
    revision: 0,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000000,
  });
  vi.mocked(queries.useCreateFederationIssuer).mockReturnValue({
    mutateAsync: createMutateAsync,
    isPending: false,
  } as never);

  renderPage();

  fireEvent.click(
    screen.getAllByRole('button', { name: 'Add issuer manually' })[0],
  );
  fireEvent.change(screen.getByLabelText('Display name'), {
    target: { value: 'Okta' },
  });
  fireEvent.change(screen.getByLabelText('Issuer URL'), {
    target: { value: 'https://example.okta.com' },
  });
  fireEvent.change(screen.getByLabelText('Accepted audiences'), {
    target: { value: 'cc-lb, mcp' },
  });

  fireEvent.click(screen.getByRole('button', { name: 'Create issuer' }));

  await waitFor(() => {
    expect(createMutateAsync).toHaveBeenCalledWith({
      name: 'Okta',
      issuer_url: 'https://example.okta.com',
      audiences: ['cc-lb', 'mcp'],
      jwks_uri: null,
      proxy_header: null,
      fallback_subject_claim: null,
      inline_jwks: null,
      enabled: true,
    });
  });
});

test('handles signing key rotate and retire confirmation dialogs and 409 conflict banner', async () => {
  const rotateMutateAsync = vi.fn().mockResolvedValue({
    signing_key: { kid: 'fed-2', status: 'active' },
  });
  const retireMutateAsync = vi.fn().mockResolvedValue({
    signing_key: { kid: 'fed-old', status: 'retired' },
  });
  const updateIssuerMutateAsync = vi
    .fn()
    .mockRejectedValue(
      new ApiError(409, 'conflict', { message: 'stale revision' }, 'Conflict'),
    );

  vi.mocked(queries.useRotateFederationSigningKey).mockReturnValue({
    mutateAsync: rotateMutateAsync,
    isPending: false,
  } as never);
  vi.mocked(queries.useRetireFederationSigningKey).mockReturnValue({
    mutateAsync: retireMutateAsync,
    isPending: false,
  } as never);
  vi.mocked(queries.useUpdateFederationIssuer).mockReturnValue({
    mutateAsync: updateIssuerMutateAsync,
    isPending: false,
  } as never);

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: {
      issuers: [
        {
          id: 'fdis_1',
          name: 'Google',
          issuer_url: 'https://accounts.google.com',
          audiences: ['cc-lb'],
          enabled: true,
          seeded_by_config: false,
          revision: 3,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    },
    isLoading: false,
    refetch: vi.fn(),
  } as never);

  vi.mocked(queries.useFederationSigningKeys).mockReturnValue({
    data: {
      signing_keys: [
        {
          kid: 'fed-active',
          algorithm: 'EdDSA',
          public_key_b64: 'abc',
          status: 'active',
          created_at_unix_secs: 1700000100,
        },
        {
          kid: 'fed-old',
          algorithm: 'EdDSA',
          public_key_b64: 'def',
          status: 'verify_only',
          created_at_unix_secs: 1700000000,
          rotated_at_unix_secs: 1700000100,
        },
      ],
    },
    isLoading: false,
  } as never);

  renderPage();

  // Open Signing keys pane from left rail
  fireEvent.click(screen.getByRole('button', { name: /Signing keys/i }));

  // Rotate signing key dialog
  fireEvent.click(screen.getByRole('button', { name: 'Rotate signing key' }));
  fireEvent.click(screen.getByRole('button', { name: 'Rotate key' }));
  await waitFor(() => expect(rotateMutateAsync).toHaveBeenCalledTimes(1));

  // Active key cannot be retired, verify_only key can
  const retireButtons = screen.getAllByRole('button', { name: 'Retire' });
  expect((retireButtons[0] as HTMLButtonElement).disabled).toBe(true);
  expect((retireButtons[1] as HTMLButtonElement).disabled).toBe(false);
  fireEvent.click(retireButtons[1]);
  fireEvent.click(screen.getByRole('button', { name: 'Retire key' }));
  await waitFor(() =>
    expect(retireMutateAsync).toHaveBeenCalledWith('fed-old'),
  );

  // Switch back to Google issuer and trigger 409 conflict on editing issuer
  fireEvent.click(screen.getByRole('button', { name: /Google/i }));
  fireEvent.click(screen.getByRole('button', { name: 'Edit' }));
  fireEvent.click(screen.getByRole('button', { name: 'Save issuer' }));
  await waitFor(() => {
    expect(screen.getByText('Revision conflict')).toBeDefined();
  });
});

test('editing an existing rule omits unexposed exact_claims, allowed_upstreams, and default_limits so storage preserves them losslessly', async () => {
  const updateRuleMutateAsync = vi.fn().mockResolvedValue({
    id: 'rule_1',
    revision: 3,
  });
  vi.mocked(queries.useUpdateFederationRule).mockReturnValue({
    mutate: vi.fn(),
    mutateAsync: updateRuleMutateAsync,
    isPending: false,
  } as never);

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: {
      issuers: [
        {
          id: 'fdis_1',
          name: 'Google',
          issuer_url: 'https://accounts.google.com',
          audiences: ['cc-lb'],
          enabled: true,
          seeded_by_config: false,
          revision: 1,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    },
    isLoading: false,
    refetch: vi.fn(),
  } as never);

  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [
        {
          id: 'rule_1',
          issuer_id: 'fdis_1',
          name: 'Engineering JIT',
          match_claims: {
            email_domain: 'example.com',
            groups_any: ['eng'],
            exact_claims: { hd: 'example.com', department: 'core' },
            allow_unverified_email: false,
          },
          mapping_mode: 'jit_human',
          jit_template: {
            name_prefix: 'eng',
            allowed_models: ['claude-sonnet-4-5'],
            allowed_upstreams: ['00000000-0000-4000-8000-000000000099'],
            default_limits: [
              { kind: 'requests', window_secs: 60, cap_micros: 120 },
            ],
          },
          token_ttl_secs: 900,
          enabled: true,
          seeded_by_config: true,
          revision: 2,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    },
    isLoading: false,
    refetch: vi.fn(),
  } as never);

  renderPage();

  fireEvent.click(screen.getByRole('button', { name: 'Edit Engineering JIT' }));
  fireEvent.click(screen.getByRole('button', { name: 'Save rule' }));

  await waitFor(() => expect(updateRuleMutateAsync).toHaveBeenCalledTimes(1));
  const call = updateRuleMutateAsync.mock.calls[0]?.[0];
  expect(call?.id).toBe('rule_1');
  expect(call?.revision).toBe(2);
  expect(call?.body?.match_claims?.exact_claims).toBeUndefined();
  expect(call?.body?.jit_template?.allowed_upstreams).toBeUndefined();
  expect(call?.body?.jit_template?.default_limits).toBeUndefined();
});

test('reloads latest revision inside open edit modal and distinguishes dependency 409 conflicts', async () => {
  const initialIssuer = {
    id: 'fdis_1',
    name: 'Google',
    issuer_url: 'https://accounts.google.com',
    audiences: ['cc-lb'],
    enabled: true,
    seeded_by_config: false,
    revision: 1,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000000,
  };
  const refreshedIssuer = {
    ...initialIssuer,
    name: 'Google Updated',
    revision: 2,
  };
  const refetchIssuers = vi
    .fn()
    .mockResolvedValue({ data: { issuers: [refreshedIssuer] } });

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [initialIssuer] },
    isLoading: false,
    isError: false,
    refetch: refetchIssuers,
  } as never);

  const updateIssuerMutateAsync = vi
    .fn()
    .mockRejectedValueOnce(
      new ApiError(
        409,
        'stale_revision',
        {
          error: 'stale_revision',
          current_revision: 2,
        },
        'Conflict',
      ),
    )
    .mockResolvedValueOnce(refreshedIssuer);
  vi.mocked(queries.useUpdateFederationIssuer).mockReturnValue({
    mutateAsync: updateIssuerMutateAsync,
    isPending: false,
  } as never);

  const deleteIssuerMutateAsync = vi
    .fn()
    .mockRejectedValueOnce(
      new ApiError(
        409,
        'conflict',
        { message: 'FOREIGN KEY constraint failed' },
        'Conflict',
      ),
    );
  vi.mocked(queries.useDeleteFederationIssuer).mockReturnValue({
    mutateAsync: deleteIssuerMutateAsync,
    isPending: false,
  } as never);

  renderPage();

  // 1. Trigger stale revision 409 inside edit modal -> Reload latest -> retry uses rev 2
  fireEvent.click(screen.getByRole('button', { name: 'Edit' }));
  fireEvent.click(screen.getByRole('button', { name: 'Save issuer' }));
  await waitFor(() => {
    expect(screen.getByRole('button', { name: 'Reload latest' })).toBeDefined();
  });
  fireEvent.click(screen.getByRole('button', { name: 'Reload latest' }));
  await waitFor(() => {
    expect(screen.getByText('Latest revision loaded')).toBeDefined();
  });
  fireEvent.click(screen.getByRole('button', { name: 'Save issuer' }));
  await waitFor(() => {
    expect(updateIssuerMutateAsync).toHaveBeenLastCalledWith(
      expect.objectContaining({ id: 'fdis_1', revision: 2 }),
    );
  });

  // 2. Trigger dependency 409 inside delete dialog -> shows "Cannot delete issuer", not "Revision conflict"
  fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
  fireEvent.click(screen.getByRole('button', { name: 'Delete issuer' }));
  await waitFor(() => {
    expect(screen.getByText('Cannot delete issuer')).toBeDefined();
    expect(screen.queryByText('Revision conflict')).toBeNull();
  });
});

test('keeps Reload latest available on refetch error and ignores stale reload after dialog dismissal', async () => {
  const initialIssuer = {
    id: 'fdis_1',
    name: 'Google',
    issuer_url: 'https://accounts.google.com',
    audiences: ['cc-lb'],
    enabled: true,
    seeded_by_config: false,
    revision: 1,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000000,
  };
  let resolveSecondRefetch!: (value: {
    isError: boolean;
    data: { issuers: (typeof initialIssuer)[] };
  }) => void;
  const secondRefetchPromise = new Promise<{
    isError: boolean;
    data: { issuers: (typeof initialIssuer)[] };
  }>((resolve) => {
    resolveSecondRefetch = resolve;
  });

  const refetchIssuers = vi
    .fn()
    .mockResolvedValueOnce({
      isError: true,
      data: { issuers: [initialIssuer] },
    })
    .mockReturnValueOnce(secondRefetchPromise);

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [initialIssuer] },
    isLoading: false,
    isError: false,
    refetch: refetchIssuers,
  } as never);

  const updateIssuerMutateAsync = vi.fn().mockRejectedValueOnce(
    new ApiError(
      409,
      'conflict',
      {
        message: 'federation issuer revision conflict; current revision is 2',
      },
      'Conflict',
    ),
  );
  vi.mocked(queries.useUpdateFederationIssuer).mockReturnValue({
    mutateAsync: updateIssuerMutateAsync,
    isPending: false,
  } as never);

  renderPage();

  fireEvent.click(screen.getByRole('button', { name: 'Edit' }));
  fireEvent.click(screen.getByRole('button', { name: 'Save issuer' }));
  await waitFor(() => {
    expect(screen.getByRole('button', { name: 'Reload latest' })).toBeDefined();
  });

  // 1. Failed refetch even with stale cached data keeps "Reload latest" and does NOT report success.
  fireEvent.click(screen.getByRole('button', { name: 'Reload latest' }));
  await waitFor(() => {
    expect(screen.getByText(/Failed to load the latest issuer/)).toBeDefined();
  });
  expect(screen.queryByText('Latest revision loaded')).toBeNull();
  expect(screen.getByRole('button', { name: 'Reload latest' })).toBeDefined();

  // 2. Dismissing dialog while refetch is in-flight prevents stale async completion from reopening or restoring modal.
  fireEvent.click(screen.getByRole('button', { name: 'Reload latest' }));
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  await waitFor(() => {
    expect(screen.queryByRole('button', { name: 'Save issuer' })).toBeNull();
  });
  resolveSecondRefetch({
    isError: false,
    data: { issuers: [{ ...initialIssuer, revision: 2 }] },
  });
  await Promise.resolve();
  expect(screen.queryByRole('button', { name: 'Save issuer' })).toBeNull();
  expect(screen.queryByText('Latest revision loaded')).toBeNull();
});

test('round-trips discrete group and audience matchers without patching untouched lists', async () => {
  const dnGroup = 'CN=Engineering,OU=Groups,DC=example,DC=com';
  const extraGroup = 'CN=Platform,OU=Teams,DC=example,DC=com';
  const updateRuleMutateAsync = vi.fn().mockResolvedValue({
    id: 'rule_dn',
    revision: 2,
  });
  vi.mocked(queries.useUpdateFederationRule).mockReturnValue({
    mutate: vi.fn(),
    mutateAsync: updateRuleMutateAsync,
    isPending: false,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: {
      issuers: [
        {
          id: 'fdis_1',
          name: 'Okta',
          issuer_url: 'https://okta.example.com',
          audiences: ['cc-lb', 'cc-lb-build'],
          enabled: true,
          seeded_by_config: false,
          revision: 1,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    },
    isLoading: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [
        {
          id: 'rule_dn',
          issuer_id: 'fdis_1',
          name: 'Original DN Rule',
          match_claims: {
            email_domain: 'example.com',
            groups_any: [dnGroup],
            audiences_any: ['cc-lb'],
            allow_unverified_email: false,
          },
          mapping_mode: 'jit_human',
          jit_template: {
            name_prefix: 'eng',
            allowed_models: [],
            allowed_upstreams: [],
            default_limits: [],
          },
          token_ttl_secs: 900,
          enabled: true,
          seeded_by_config: false,
          revision: 1,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    },
    isLoading: false,
    isError: false,
    refetch: vi.fn(),
  } as never);

  renderPage();
  expect(screen.getByTitle('aud=cc-lb')).toBeDefined();

  // 1. Clicking the "groups any" label does NOT trigger a remove-group button,
  //    and renaming without touching groups_any omits groups_any from PATCH body.
  fireEvent.click(
    screen.getByRole('button', { name: 'Edit Original DN Rule' }),
  );
  fireEvent.click(screen.getByText('groups any'));
  expect(screen.getByLabelText(`Remove group ${dnGroup}`)).toBeDefined();
  expect(
    screen.getByRole('button', { name: 'Remove audience cc-lb' }),
  ).toBeDefined();
  fireEvent.change(screen.getByDisplayValue('Original DN Rule'), {
    target: { value: 'Renamed DN Rule' },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Save rule' }));

  await waitFor(() => expect(updateRuleMutateAsync).toHaveBeenCalledTimes(1));
  const firstCall = updateRuleMutateAsync.mock.calls[0]?.[0];
  expect(firstCall?.body?.name).toBe('Renamed DN Rule');
  expect(firstCall?.body?.match_claims?.groups_any).toBeUndefined();
  expect(firstCall?.body?.match_claims?.audiences_any).toBeUndefined();

  // 2. Add a group containing commas via the discrete group input -> stored as a single intact element.
  fireEvent.click(
    screen.getByRole('button', { name: 'Edit Original DN Rule' }),
  );
  fireEvent.change(
    screen.getByPlaceholderText('CN=Engineering,OU=Groups,DC=example,DC=com'),
    {
      target: { value: extraGroup },
    },
  );
  fireEvent.click(screen.getByRole('button', { name: 'Add group' }));
  fireEvent.click(
    screen.getByRole('button', { name: 'Remove audience cc-lb' }),
  );
  fireEvent.change(screen.getByLabelText('audiences any'), {
    target: { value: 'cc-lb-build' },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Save rule' }));

  await waitFor(() => expect(updateRuleMutateAsync).toHaveBeenCalledTimes(2));
  const secondCall = updateRuleMutateAsync.mock.calls[1]?.[0];
  expect(secondCall?.body?.match_claims?.groups_any).toEqual([
    dnGroup,
    extraGroup,
  ]);
  expect(secondCall?.body?.match_claims?.audiences_any).toEqual([
    'cc-lb-build',
  ]);
});

test('distinguishes signing-key load failure from empty key list and hides rotate when none loaded', () => {
  const refetchKeys = vi.fn();
  vi.mocked(queries.useFederationSigningKeys).mockReturnValue({
    data: undefined,
    isLoading: false,
    isError: true,
    error: new Error('network down'),
    refetch: refetchKeys,
  } as never);

  renderPage();
  fireEvent.click(screen.getByRole('button', { name: /Signing keys/i }));

  expect(screen.getByText('Failed to load signing keys')).toBeDefined();
  expect(screen.queryByText('Mint signing key')).toBeNull();
  expect(
    screen.queryByRole('button', { name: 'Rotate signing key' }),
  ).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
  expect(refetchKeys).toHaveBeenCalledTimes(1);
});

test('separates Configuration and Automated setup into tabs with Connect link in trailing slot', () => {
  renderPage();

  const tablist = screen.getByRole('tablist', { name: 'Federation sections' });
  expect(
    screen
      .getByRole('tab', { name: /Configuration/ })
      .getAttribute('aria-selected'),
  ).toBe('true');
  expect(
    screen
      .getByRole('tab', { name: 'Automated setup' })
      .getAttribute('aria-selected'),
  ).toBe('false');
  expect(screen.queryByText('Admin federation setup prompt')).toBeNull();

  const connectLink = screen.getByRole('link', {
    name: /User onboarding in Connect/,
  });
  expect(connectLink.getAttribute('href')).toBe('/connect?auth=federation');
  expect(tablist.contains(connectLink)).toBe(false);
  expect(within(tablist).queryByRole('link')).toBeNull();

  // Empty-state AI agent button switches to Automated setup tab and hides CRUD tables.
  fireEvent.click(screen.getByRole('button', { name: 'Set up with AI agent' }));
  expect(screen.getByText('Admin federation setup prompt')).toBeDefined();
  expect(screen.queryByText('No OIDC issuers configured')).toBeNull();
  expect(routeMocks.navigate).toHaveBeenCalledTimes(1);

  // Handoff action returns to Configuration tab.
  fireEvent.click(screen.getByRole('button', { name: /Open Configuration/ }));
  expect(screen.getByText('No OIDC issuers configured')).toBeDefined();
  expect(screen.queryByText('Admin federation setup prompt')).toBeNull();
});

test('opens Automated setup tab directly when ?tab=setup is present', () => {
  routeMocks.search = { tab: 'setup' };
  renderPage();

  expect(
    screen
      .getByRole('tab', { name: 'Automated setup' })
      .getAttribute('aria-selected'),
  ).toBe('true');
  expect(screen.getByText('Admin federation setup prompt')).toBeDefined();
  expect(screen.queryByText('No OIDC issuers configured')).toBeNull();
});

test('suppresses Empty/zero claims on error or paused pending state, keeps unfiltered rule total, and refetches on Configuration handoff', async () => {
  const networkError = new Error('network error');
  const fullRules: FederationRule[] = [
    {
      id: 'rule_1',
      issuer_id: 'fdis_1',
      name: 'Google Rule',
      match_claims: {
        email_domain: 'example.com',
        allow_unverified_email: false,
      },
      mapping_mode: 'jit_human',
      jit_template: {
        name_prefix: 'eng',
        allowed_models: [],
        allowed_upstreams: [],
        default_limits: [],
      },
      token_ttl_secs: 900,
      enabled: true,
      seeded_by_config: false,
      revision: 1,
      created_at_unix_secs: 1700000000,
      updated_at_unix_secs: 1700000000,
    },
    {
      id: 'rule_2',
      issuer_id: 'fdis_2',
      name: 'Okta Rule',
      match_claims: {
        email_domain: 'example.com',
        allow_unverified_email: false,
      },
      mapping_mode: 'jit_human',
      jit_template: {
        name_prefix: 'eng',
        allowed_models: [],
        allowed_upstreams: [],
        default_limits: [],
      },
      token_ttl_secs: 900,
      enabled: true,
      seeded_by_config: false,
      revision: 1,
      created_at_unix_secs: 1700000000,
      updated_at_unix_secs: 1700000000,
    },
  ];
  const refetchIssuers = vi.fn(() =>
    Promise.resolve(failedQuery<{ issuers: FederationIssuer[] }>(networkError)),
  );
  const refetchRules = vi.fn(() =>
    Promise.resolve(successQuery({ rules: fullRules })),
  );
  const refetchIdentities = vi.fn(() =>
    Promise.resolve(
      successQuery<{ identities: FederationExternalIdentity[] }>({
        identities: [],
      }),
    ),
  );
  const refetchKeys = vi.fn(() =>
    Promise.resolve(
      successQuery<{ signing_keys: FederationSigningKey[] }>({
        signing_keys: [],
      }),
    ),
  );
  const refetchPrincipals = vi.fn(() =>
    Promise.resolve(
      successQuery<{ principals: queries.Principal[] }>({ principals: [] }),
    ),
  );

  // 1a. Offline paused initial query (`isPending: true, isLoading: false, fetchStatus: 'paused', data: undefined`)
  //     must suppress both `Empty` badge / `No OIDC issuers configured` and "No issuers registered yet".
  const toPausedPending = <TData,>(
    base: UseQueryResult<TData, Error>,
  ): UseQueryResult<TData, Error> => {
    if (base.status !== 'pending') {
      throw new Error('expected pending query result');
    }
    return {
      ...base,
      isLoading: false,
      isInitialLoading: false,
      isFetching: false,
      isPaused: true,
      fetchStatus: 'paused',
    };
  };
  const pausedIssuers = toPausedPending(
    pendingQuery<{ issuers: FederationIssuer[] }>(),
  );
  const pausedRules = toPausedPending(
    pendingQuery<{ rules: FederationRule[] }>(),
  );
  vi.mocked(queries.useFederationIssuers).mockReturnValue(pausedIssuers);
  vi.mocked(queries.useFederationRules).mockReturnValue(pausedRules);
  vi.mocked(queries.useFederationIdentities).mockReturnValue(
    successQuery<{ identities: FederationExternalIdentity[] }>(
      { identities: [] },
      { refetch: refetchIdentities },
    ),
  );
  vi.mocked(queries.useFederationSigningKeys).mockReturnValue(
    successQuery<{ signing_keys: FederationSigningKey[] }>(
      { signing_keys: [] },
      { refetch: refetchKeys },
    ),
  );
  vi.mocked(queries.usePrincipals).mockReturnValue(
    successQuery<{ principals: queries.Principal[] }>(
      { principals: [] },
      { refetch: refetchPrincipals },
    ),
  );

  routeMocks.search = { tab: 'setup' };
  const pausedSetupRender = renderPage();
  const pausedConfigTab = screen.getByRole('tab', { name: /Configuration/ });
  expect(within(pausedConfigTab).queryByText('Empty')).toBeNull();
  expect(
    screen.getByText('Checking registered issuers and rules…'),
  ).toBeDefined();
  expect(screen.queryByText(/No issuers registered yet/)).toBeNull();
  pausedSetupRender.unmount();

  routeMocks.search = {};
  const pausedConfigRender = renderPage();
  expect(screen.queryByText('No OIDC issuers configured')).toBeNull();
  expect(screen.queryByText('No mapping rules')).toBeNull();
  pausedConfigRender.unmount();

  // 1b. Issuer load error suppresses both Configuration `Empty` badge and setup empty text.
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    failedQuery<{ issuers: FederationIssuer[] }>(networkError, {
      refetch: refetchIssuers,
    }),
  );
  vi.mocked(queries.useFederationRules).mockImplementation(
    (issuerId?: string) =>
      successQuery(
        {
          rules: issuerId ? [fullRules[0]] : fullRules,
        },
        { refetch: refetchRules },
      ),
  );

  routeMocks.search = { tab: 'setup' };
  const errorRender = renderPage();
  const configTab = screen.getByRole('tab', { name: /Configuration/ });
  expect(within(configTab).queryByText('Empty')).toBeNull();
  expect(
    screen.getByText(
      'Could not load registered issuers. Open Configuration to inspect or retry.',
    ),
  ).toBeDefined();
  expect(screen.queryByText(/No issuers registered yet/)).toBeNull();

  // 2. Open Configuration handoff triggers refetch across Federation queries.
  fireEvent.click(screen.getByRole('button', { name: /Open Configuration/ }));
  expect(refetchIssuers).toHaveBeenCalledTimes(1);
  expect(refetchRules).toHaveBeenCalled();
  expect(refetchIdentities).toHaveBeenCalledTimes(1);
  expect(refetchKeys).toHaveBeenCalledTimes(1);
  expect(refetchPrincipals).toHaveBeenCalledTimes(1);
  errorRender.unmount();

  // 3. Filtering rules to one issuer on Configuration keeps unfiltered rule total in Automated setup.
  const twoIssuers: FederationIssuer[] = [
    {
      id: 'fdis_1',
      name: 'Google',
      issuer_url: 'https://accounts.google.com',
      audiences: ['cc-lb'],
      enabled: true,
      seeded_by_config: false,
      revision: 1,
      created_at_unix_secs: 1700000000,
      updated_at_unix_secs: 1700000000,
    },
    {
      id: 'fdis_2',
      name: 'Okta',
      issuer_url: 'https://okta.example.com',
      audiences: ['cc-lb'],
      enabled: true,
      seeded_by_config: false,
      revision: 1,
      created_at_unix_secs: 1700000000,
      updated_at_unix_secs: 1700000000,
    },
  ];
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({ issuers: twoIssuers }, { refetch: refetchIssuers }),
  );
  routeMocks.search = {};
  const user = createSdkUser();
  renderPage();

  // First issuer (Google) is selected by default, scoping out Okta Rule.
  expect(screen.queryByText('Okta Rule')).toBeNull();

  // Automated setup still reports the unfiltered rule total after a keyboard switch.
  focusSdk(screen.getByRole('tab', { name: /Configuration/ }));
  await user.keyboard('{ArrowRight}');
  expect(document.activeElement).toBe(
    screen.getByRole('tab', { name: 'Automated setup' }),
  );
  expect(
    screen.getByText('Live state: 2 issuers · 2 rules currently registered.'),
  ).toBeDefined();
});

test('renders proxy_header badge on issuer row and submits proxy_header on create', async () => {
  const createMutateAsync = vi.fn().mockResolvedValue({
    id: 'fdis_cf',
    name: 'Cloudflare Access',
    issuer_url: 'https://runbear.cloudflareaccess.com',
    proxy_header: 'cf-access-jwt-assertion',
    audiences: ['aud-cf'],
    enabled: true,
    seeded_by_config: false,
    revision: 0,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000000,
  });
  vi.mocked(queries.useCreateFederationIssuer).mockReturnValue({
    mutateAsync: createMutateAsync,
    isPending: false,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({
      issuers: [
        {
          id: 'fdis_existing',
          name: 'CF WARP',
          issuer_url: 'https://team.cloudflareaccess.com',
          proxy_header: 'cf-access-jwt-assertion',
          audiences: ['aud-1'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );

  renderPage();

  expect(screen.getByText('header: cf-access-jwt-assertion')).toBeDefined();

  fireEvent.click(screen.getByRole('button', { name: 'Add issuer' }));
  fireEvent.change(screen.getByLabelText('Display name'), {
    target: { value: 'Cloudflare Access' },
  });
  fireEvent.change(screen.getByLabelText('Issuer URL'), {
    target: { value: 'https://runbear.cloudflareaccess.com' },
  });
  fireEvent.change(screen.getByLabelText('Accepted audiences'), {
    target: { value: 'aud-cf' },
  });
  fireEvent.change(screen.getByLabelText('Proxy header (optional)'), {
    target: { value: 'cf-access-jwt-assertion' },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Create issuer' }));

  await waitFor(() => {
    expect(createMutateAsync).toHaveBeenCalledWith({
      name: 'Cloudflare Access',
      issuer_url: 'https://runbear.cloudflareaccess.com',
      audiences: ['aud-cf'],
      jwks_uri: null,
      proxy_header: 'cf-access-jwt-assertion',
      fallback_subject_claim: null,
      inline_jwks: null,
      enabled: true,
    });
  });
});

test('renders fallback_subject_claim badge and submits create/edit/clear payloads', async () => {
  const createMutateAsync = vi.fn().mockResolvedValue({
    id: 'fdis_svc',
    name: 'CF Service Token',
    issuer_url: 'https://svc.cloudflareaccess.com',
    proxy_header: 'cf-access-jwt-assertion',
    fallback_subject_claim: 'common_name',
    audiences: ['aud-svc'],
    enabled: true,
    seeded_by_config: false,
    revision: 0,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000000,
  });
  const updateMutateAsync = vi.fn().mockResolvedValue({
    id: 'fdis_existing',
    name: 'CF WARP',
    issuer_url: 'https://team.cloudflareaccess.com',
    proxy_header: 'cf-access-jwt-assertion',
    fallback_subject_claim: null,
    audiences: ['aud-1'],
    enabled: true,
    seeded_by_config: false,
    revision: 1,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000010,
  });
  vi.mocked(queries.useCreateFederationIssuer).mockReturnValue({
    mutateAsync: createMutateAsync,
    isPending: false,
  } as never);
  vi.mocked(queries.useUpdateFederationIssuer).mockReturnValue({
    mutateAsync: updateMutateAsync,
    isPending: false,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({
      issuers: [
        {
          id: 'fdis_existing',
          name: 'CF WARP',
          issuer_url: 'https://team.cloudflareaccess.com',
          proxy_header: 'cf-access-jwt-assertion',
          fallback_subject_claim: 'common_name',
          audiences: ['aud-1'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );

  renderPage();

  expect(screen.getByText('fallback sub: common_name')).toBeDefined();

  // Create with fallback_subject_claim inside Advanced disclosure
  fireEvent.click(screen.getByRole('button', { name: 'Add issuer' }));
  fireEvent.change(screen.getByLabelText('Display name'), {
    target: { value: 'CF Service Token' },
  });
  fireEvent.change(screen.getByLabelText('Issuer URL'), {
    target: { value: 'https://svc.cloudflareaccess.com' },
  });
  fireEvent.change(screen.getByLabelText('Accepted audiences'), {
    target: { value: 'aud-svc' },
  });
  fireEvent.change(screen.getByLabelText('Fallback subject claim (optional)'), {
    target: { value: 'common_name' },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Create issuer' }));

  await waitFor(() => {
    expect(createMutateAsync).toHaveBeenCalledWith({
      name: 'CF Service Token',
      issuer_url: 'https://svc.cloudflareaccess.com',
      audiences: ['aud-svc'],
      jwks_uri: null,
      proxy_header: null,
      fallback_subject_claim: 'common_name',
      inline_jwks: null,
      enabled: true,
    });
  });

  // Edit existing issuer: Advanced disclosure opens automatically and clearing sends null
  fireEvent.click(screen.getByRole('button', { name: 'Edit' }));
  const editInput = screen.getByLabelText(
    'Fallback subject claim (optional)',
  ) as HTMLInputElement;
  expect(editInput.value).toBe('common_name');
  expect(editInput.closest('details')?.open).toBe(true);
  fireEvent.change(editInput, { target: { value: '' } });
  expect(editInput.closest('details')?.open).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: 'Save issuer' }));

  await waitFor(() => {
    expect(updateMutateAsync).toHaveBeenCalledWith({
      id: 'fdis_existing',
      revision: 0,
      body: {
        name: 'CF WARP',
        issuer_url: 'https://team.cloudflareaccess.com',
        audiences: ['aud-1'],
        jwks_uri: null,
        proxy_header: 'cf-access-jwt-assertion',
        fallback_subject_claim: null,
        inline_jwks: null,
        enabled: true,
      },
    });
  });
});

test('supports selecting JIT principal name source on create/edit and displays non-default source quietly', async () => {
  const createRuleMutate = vi.fn().mockResolvedValue({
    id: 'rule_new',
    issuer_id: 'fdis_1',
    name: 'warp-users',
    match_claims: { email_domain: 'runbear.io', allow_unverified_email: true },
    mapping_mode: 'jit_human',
    jit_template: {
      name_source: 'email_local',
      allowed_models: [],
      allowed_upstreams: [],
      default_limits: [],
    },
    token_ttl_secs: 900,
    enabled: true,
    seeded_by_config: false,
    revision: 0,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000000,
  });
  vi.mocked(queries.useCreateFederationRule).mockReturnValue({
    mutateAsync: createRuleMutate,
    isPending: false,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({
      issuers: [
        {
          id: 'fdis_1',
          name: 'Cloudflare Access',
          issuer_url: 'https://runbear.cloudflareaccess.com',
          proxy_header: 'cf-access-jwt-assertion',
          audiences: ['aud-1'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );
  vi.mocked(queries.useFederationRules).mockReturnValue(
    successQuery({
      rules: [
        {
          id: 'rule_email_default',
          issuer_id: 'fdis_1',
          name: 'Default email rule',
          match_claims: {
            email_domain: 'example.com',
            allow_unverified_email: false,
          },
          mapping_mode: 'jit_human',
          jit_template: {
            name_source: 'email',
            allowed_models: [],
            allowed_upstreams: [],
            default_limits: [],
          },
          token_ttl_secs: 900,
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
        {
          id: 'rule_local_prefixed',
          issuer_id: 'fdis_1',
          name: 'Prefixed local rule',
          match_claims: {
            email_domain: 'example.org',
            allow_unverified_email: false,
          },
          mapping_mode: 'jit_human',
          jit_template: {
            name_prefix: 'warp',
            name_source: 'email_local',
            allowed_models: [],
            allowed_upstreams: [],
            default_limits: [],
          },
          token_ttl_secs: 900,
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );

  renderPage();

  // Default email source without prefix does not print redundant name metadata.
  expect(screen.queryByText(/name: email\b/)).toBeNull();
  expect(screen.getByText('prefix: warp · name: email_local')).toBeDefined();

  const user = createSdkUser();
  await user.click(screen.getByRole('button', { name: 'Add rule' }));
  fireEvent.change(screen.getByLabelText('Rule name'), {
    target: { value: 'warp-users' },
  });
  fireEvent.change(screen.getByLabelText('email domain'), {
    target: { value: 'runbear.io' },
  });
  const sourceTrigger = document.getElementById('fed-rule-jit-name-source');
  expect(sourceTrigger).not.toBeNull();
  await user.click(sourceTrigger as HTMLElement);
  await user.click(
    await screen.findByRole('option', { name: 'Email local part (user)' }),
  );
  await user.click(screen.getByRole('button', { name: 'Create rule' }));

  await waitFor(() => {
    expect(createRuleMutate).toHaveBeenCalledWith(
      expect.objectContaining({
        name: 'warp-users',
        mapping_mode: 'jit_human',
        jit_template: {
          name_prefix: null,
          name_source: 'email_local',
          allowed_models: [],
          allowed_upstreams: [],
          default_limits: [],
        },
      }),
    );
  });
});

test('Automated setup defaults Proxy URL from status.public_proxy_url while keeping Admin URL on window origin', () => {
  vi.mocked(queries.useStatus).mockReturnValue({
    data: {
      uptime_secs: 120,
      public_proxy_url: 'https://proxy.example.com',
    },
    isLoading: false,
  } as never);
  routeMocks.search = { tab: 'setup' };
  renderPage();

  expect((screen.getByLabelText('Proxy URL') as HTMLInputElement).value).toBe(
    'https://proxy.example.com',
  );
  expect((screen.getByLabelText('Admin URL') as HTMLInputElement).value).toBe(
    window.location.origin,
  );
});

test('explicit_principal mapping rule target links to the principal detail page and External identities explains jit_human scope', () => {
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: {
      issuers: [
        {
          id: 'fdis_1',
          name: 'k8s-demo',
          issuer_url: 'https://issuer.example.test',
          audiences: ['https://proxy.example.test'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    },
    isLoading: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [
        {
          id: 'rule_exp',
          issuer_id: 'fdis_1',
          name: 'worker-rule',
          match_claims: { sub_exact: 'system:serviceaccount:ns:sa' },
          mapping_mode: 'explicit_principal',
          target_principal_id: '00000000-0000-4000-8000-000000000001',
          jit_template: null,
          token_ttl_secs: 900,
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    },
    isLoading: false,
    refetch: vi.fn(),
  } as never);

  renderPage();

  const targetLink = screen.getByRole('link', { name: '→ alice' });
  expect(targetLink.getAttribute('href')).toBe(
    '/principals?selectedId=00000000-0000-4000-8000-000000000001',
  );
  expect(
    screen.getByRole('button', { name: 'External identities info' }),
  ).toBeDefined();
  expect(
    screen.getByText(
      'Identities appear automatically after a user signs in via a jit_human rule for this issuer. Fixed explicit_principal mappings are shown in Mapping rules above.',
    ),
  ).toBeDefined();
});

test('explicit_principal rule targeting a deleted or missing principal renders unavailable text without linking', () => {
  const missingPrincipalId = '00000000-0000-4000-8000-000000000999';
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: {
      issuers: [
        {
          id: 'fdis_1',
          name: 'k8s-demo',
          issuer_url: 'https://issuer.example.test',
          audiences: ['https://proxy.example.test'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    },
    isLoading: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [
        {
          id: 'rule_orphan',
          issuer_id: 'fdis_1',
          name: 'orphan-rule',
          match_claims: { sub_exact: 'system:serviceaccount:ns:old' },
          mapping_mode: 'explicit_principal',
          target_principal_id: missingPrincipalId,
          jit_template: null,
          token_ttl_secs: 900,
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    },
    isLoading: false,
    refetch: vi.fn(),
  } as never);

  renderPage();

  expect(
    screen.queryByRole('link', { name: new RegExp(missingPrincipalId) }),
  ).toBeNull();
  expect(
    screen.getByText(`→ ${missingPrincipalId} (unavailable)`),
  ).toBeDefined();
});

test('gates Allow fallback subject claim behind explicit_principal + sub_exact and renders fallback sub badge', async () => {
  const sdk = createSdkTestAgent();
  const createRuleMutate = vi.fn().mockResolvedValue({
    id: 'rule_fallback',
    issuer_id: 'fdis_cf',
    name: 'homelab-svc',
    match_claims: {
      sub_exact: 'svc-123.access',
      allow_fallback_subject: true,
    },
    mapping_mode: 'explicit_principal',
    target_principal_id: 'prin_1',
    token_ttl_secs: 900,
    enabled: true,
    seeded_by_config: false,
    revision: 0,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000000,
  });
  vi.mocked(queries.useCreateFederationRule).mockReturnValue({
    mutateAsync: createRuleMutate,
    isPending: false,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({
      issuers: [
        {
          id: 'fdis_cf',
          name: 'cloudflare-access',
          issuer_url: 'https://team.cloudflareaccess.com',
          proxy_header: 'cf-access-jwt-assertion',
          fallback_subject_claim: 'common_name',
          audiences: ['aud-1'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );
  vi.mocked(queries.usePrincipals).mockReturnValue(
    successQuery({
      principals: [
        {
          id: 'prin_1',
          name: 'homelab-k3s',
          kind: 'machine',
          enabled: true,
          revision: 0,
          allowed_models: [],
          allowed_upstreams: [],
          default_limits: [],
        },
      ],
    }),
  );
  vi.mocked(queries.useFederationRules).mockReturnValue(
    successQuery({
      rules: [
        {
          id: 'rule_existing',
          issuer_id: 'fdis_cf',
          name: 'existing-svc',
          match_claims: {
            sub_exact: 'existing-svc.access',
            allow_fallback_subject: true,
          },
          mapping_mode: 'explicit_principal',
          target_principal_id: 'prin_1',
          token_ttl_secs: 900,
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );

  renderPage();
  expect(screen.getByText('fallback sub')).toBeDefined();

  const user = createSdkUser();
  await user.click(screen.getByRole('button', { name: 'Add rule' }));
  fireEvent.change(screen.getByLabelText('Rule name'), {
    target: { value: 'homelab-svc' },
  });

  // Disabled under default jit_human mode.
  const fallbackSwitch = screen.getByRole('checkbox', {
    name: /Allow fallback subject claim/,
  }) as HTMLInputElement;
  expect(fallbackSwitch.disabled).toBe(true);
  expect(fallbackSwitch.checked).toBe(false);

  // Switch to explicit_principal -> switch unlocks.
  const modeTrigger = document.getElementById('fed-rule-mode');
  expect(modeTrigger).not.toBeNull();
  await user.click(modeTrigger as HTMLElement);
  await user.click(
    await screen.findByRole('option', {
      name: 'explicit_principal (fixed target)',
    }),
  );
  expect(fallbackSwitch.disabled).toBe(false);

  // The SDK's name includes the adjacent description, which can run into
  // the label in jsdom. Match the full label prefix instead of whole words.
  const switches = (await sdk.query({ kind: 'switch' })).filter(({ label }) =>
    label?.startsWith('Allow fallback subject claim'),
  );
  expect(switches).toHaveLength(1);
  const [fallback] = switches;
  expect(fallback?.actions).toContain('setChecked');
  await sdk.act([{ ref: fallback!.ref, action: 'setChecked', args: [true] }]);
  expect(fallbackSwitch.checked).toBe(true);
  await user.click(screen.getByRole('button', { name: 'Create rule' }));
  expect(
    screen.getByText('Allow fallback subject claim requires sub exact.'),
  ).toBeDefined();
  expect(createRuleMutate).not.toHaveBeenCalled();

  // Supplying sub_exact allows submission with allow_fallback_subject: true.
  fireEvent.change(screen.getByLabelText('sub exact'), {
    target: { value: 'svc-123.access' },
  });
  await user.click(screen.getByRole('button', { name: 'Create rule' }));
  await waitFor(() => {
    expect(createRuleMutate).toHaveBeenCalledWith(
      expect.objectContaining({
        name: 'homelab-svc',
        mapping_mode: 'explicit_principal',
        target_principal_id: 'prin_1',
        match_claims: expect.objectContaining({
          sub_exact: 'svc-123.access',
          allow_fallback_subject: true,
        }),
      }),
    );
  });
});

test('keeps issuer filter accessible when filtered issuer has zero rules and lets operator reset filter', async () => {
  const issuerA = {
    id: 'fdis_a',
    name: 'Issuer Alpha',
    issuer_url: 'https://alpha.example.com',
    audiences: ['cc-lb'],
    enabled: true,
    seeded_by_config: false,
    revision: 0,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000000,
  };
  const issuerB = {
    ...issuerA,
    id: 'fdis_b',
    name: 'Issuer Empty',
    issuer_url: 'https://empty.example.com',
  };
  const ruleA = {
    id: 'rule_a',
    issuer_id: 'fdis_a',
    name: 'alpha-rule',
    match_claims: { email_domain: 'example.com' },
    mapping_mode: 'jit_human' as const,
    jit_template: {
      allowed_models: [],
      allowed_upstreams: [],
      default_limits: [],
    },
    token_ttl_secs: 900,
    enabled: true,
    seeded_by_config: false,
    revision: 0,
    created_at_unix_secs: 1700000000,
    updated_at_unix_secs: 1700000000,
  };

  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({ issuers: [issuerA, issuerB] }),
  );
  vi.mocked(queries.useFederationRules).mockImplementation(((
    issuerId?: string,
  ) =>
    successQuery({
      rules: issuerId === 'fdis_b' ? [] : [ruleA],
    })) as never);

  renderPage();
  const user = createSdkUser();

  // Selecting an issuer with zero rules shows its scoped empty state with a single Add rule CTA
  await user.click(screen.getByRole('button', { name: /Issuer Empty/i }));
  expect(screen.getByText('No mapping rules for this issuer')).toBeDefined();
  expect(screen.getAllByRole('button', { name: 'Add rule' })).toHaveLength(1);

  // Switching back to Issuer Alpha shows its rule again
  await user.click(screen.getByRole('button', { name: /Issuer Alpha/i }));
  expect(screen.getByText('alpha-rule')).toBeDefined();
});

test('surfaces unmatched external identities in the rail so orphan bindings remain unlinkable', async () => {
  const unlinkMutateAsync = vi.fn().mockResolvedValue({});
  vi.mocked(queries.useUnlinkFederationIdentity).mockReturnValue({
    mutateAsync: unlinkMutateAsync,
    isPending: false,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({
      issuers: [
        {
          id: 'fdis_1',
          name: 'Google',
          issuer_url: 'https://accounts.google.com',
          audiences: ['cc-lb'],
          enabled: true,
          seeded_by_config: false,
          revision: 1,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );
  vi.mocked(queries.useFederationIdentities).mockReturnValue(
    successQuery({
      identities: [
        {
          id: 'feid_orphan',
          authority: 'https://deleted-idp.example.com',
          subject: 'sub-orphan-1',
          email_snapshot: 'alice@example.com',
          principal_id: '00000000-0000-4000-8000-000000000001',
          last_seen_unix_secs: 1700000000,
          created_at_unix_secs: 1700000000,
        },
      ],
    }),
  );

  renderPage();
  const user = createSdkUser();
  await user.click(
    screen.getByRole('button', { name: /Unmatched identities/i }),
  );
  expect(screen.getByText('https://deleted-idp.example.com')).toBeDefined();
  await user.click(screen.getByRole('button', { name: 'Unlink alice' }));
  await user.click(screen.getByRole('button', { name: 'Unlink' }));
  await waitFor(() =>
    expect(unlinkMutateAsync).toHaveBeenCalledWith('feid_orphan'),
  );
});

test('rule modal allows editing exact_claims, allowed_upstreams, default_limits, guides empty principals, and disables inputs while pending', async () => {
  const updateRuleMutateAsync = vi.fn().mockResolvedValue({
    id: 'rule_1',
    revision: 3,
  });
  vi.mocked(queries.useUpdateFederationRule).mockReturnValue({
    mutate: vi.fn(),
    mutateAsync: updateRuleMutateAsync,
    isPending: false,
  } as never);
  vi.mocked(queries.usePrincipals).mockReturnValue(
    successQuery({ principals: [] }) as never,
  );
  vi.mocked(queries.useUpstreams).mockReturnValue(
    successQuery({
      upstreams: [
        {
          id: '00000000-0000-4000-8000-000000000077',
          name: 'anthropic-main',
        },
      ],
    }) as never,
  );
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({
      issuers: [
        {
          id: 'fdis_1',
          name: 'Google',
          issuer_url: 'https://accounts.google.com',
          audiences: ['cc-lb'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );
  vi.mocked(queries.useFederationRules).mockReturnValue(
    successQuery({
      rules: [
        {
          id: 'rule_1',
          issuer_id: 'fdis_1',
          name: 'Editable JIT',
          match_claims: { email_domain: 'example.com' },
          mapping_mode: 'jit_human',
          jit_template: {
            name_source: 'email',
            allowed_models: [],
            allowed_upstreams: [],
            default_limits: [],
          },
          token_ttl_secs: 900,
          enabled: true,
          seeded_by_config: false,
          revision: 2,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );

  renderPage();
  const user = createSdkUser();
  await user.click(screen.getByRole('button', { name: 'Edit Editable JIT' }));

  // Expand Advanced claims & JIT defaults and edit exact_claims, allowed_upstreams, default_limits.
  await user.click(screen.getByText('Advanced claims & JIT defaults'));
  fireEvent.change(screen.getByLabelText('Exact claim key'), {
    target: { value: 'hd' },
  });
  fireEvent.change(screen.getByLabelText('Exact claim value'), {
    target: { value: 'example.com' },
  });
  await user.click(screen.getByRole('button', { name: 'Add exact claim' }));
  await user.click(screen.getByRole('button', { name: 'anthropic-main' }));
  await user.click(screen.getByRole('button', { name: 'Add limit' }));
  await user.click(screen.getByRole('button', { name: 'Save rule' }));

  await waitFor(() => expect(updateRuleMutateAsync).toHaveBeenCalledTimes(1));
  const payload = updateRuleMutateAsync.mock.calls[0]?.[0];
  expect(payload?.body?.match_claims?.exact_claims).toEqual({
    hd: 'example.com',
  });
  expect(payload?.body?.jit_template?.allowed_upstreams).toEqual([
    '00000000-0000-4000-8000-000000000077',
  ]);
  expect(payload?.body?.jit_template?.default_limits).toEqual([
    { kind: 'requests', window_secs: 60, cap_micros: 0 },
  ]);

  // Verify 0-principal guidance renders when switching to explicit_principal.
  await user.click(screen.getByRole('button', { name: 'Add rule' }));
  await user.click(document.getElementById('fed-rule-mode') as HTMLElement);
  await user.click(
    await screen.findByRole('option', {
      name: 'explicit_principal (fixed target)',
    }),
  );
  expect(screen.getByText('No principals available')).toBeDefined();
});

test('rule modal distinguishes upstream load failure from empty upstream configuration', async () => {
  const refetch = vi.fn().mockResolvedValue(undefined);
  vi.mocked(queries.useUpstreams).mockReturnValue({
    data: undefined,
    isLoading: false,
    isError: true,
    error: new Error('upstream list unavailable'),
    refetch,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({
      issuers: [
        {
          id: 'fdis_1',
          name: 'Google',
          issuer_url: 'https://accounts.google.com',
          audiences: ['cc-lb'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
      ],
    }),
  );
  vi.mocked(queries.useFederationRules).mockReturnValue(
    successQuery({ rules: [] }),
  );

  renderPage();
  const user = createSdkUser();
  await user.click(
    screen.getAllByRole('button', { name: 'Add rule' })[0] as HTMLElement,
  );
  await user.click(screen.getByText('Advanced claims & JIT defaults'));

  expect(screen.getByText('Could not load upstreams.')).toBeDefined();
  expect(
    screen.queryByText('No upstreams configured (unrestricted by default).'),
  ).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Retry' }));
  expect(refetch).toHaveBeenCalledTimes(1);
});

test('configuration tab pins viewport height with independent scroll panes and resets detail scroll on pane switch', async () => {
  vi.mocked(queries.useFederationIssuers).mockReturnValue(
    successQuery({
      issuers: [
        {
          id: 'fdis_1',
          name: 'gke-local',
          issuer_url: 'https://container.googleapis.com/local',
          audiences: ['cc-lb'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000000,
          updated_at_unix_secs: 1700000000,
        },
        {
          id: 'fdis_2',
          name: 'cloudflare-access',
          issuer_url: 'https://runbear.cloudflareaccess.com',
          audiences: ['cc-lb'],
          enabled: true,
          seeded_by_config: false,
          revision: 0,
          created_at_unix_secs: 1700000001,
          updated_at_unix_secs: 1700000001,
        },
      ],
    }),
  );
  vi.mocked(queries.useFederationRules).mockReturnValue(
    successQuery({ rules: [] }),
  );
  vi.mocked(queries.useFederationIdentities).mockReturnValue(
    successQuery({ identities: [] }),
  );
  vi.mocked(queries.useFederationSigningKeys).mockReturnValue(
    successQuery({ signing_keys: [] }),
  );

  renderPage();
  const user = createSdkUser();

  const issuerScroll = screen.getByTestId('federation-issuer-list-scroll');
  const detailScroll = screen.getByTestId('federation-detail-scroll');
  const railFooter = screen.getByTestId('federation-rail-footer');

  expect(issuerScroll.className).toContain('lg:overflow-y-auto');
  expect(issuerScroll.className).toContain('lg:overscroll-contain');
  expect(detailScroll.className).toContain('lg:overflow-y-auto');
  expect(detailScroll.className).toContain('lg:overscroll-contain');
  expect(railFooter.className).toContain('shrink-0');

  const rootContainer = screen
    .getByTestId('federation-split')
    .closest('div.max-w-\\[90rem\\]');
  expect(rootContainer?.className).toContain('lg:h-shell');
  expect(rootContainer?.className).toContain('lg:min-h-[36rem]');

  const scrollToSpy = vi.fn();
  detailScroll.scrollTo = scrollToSpy;

  await user.click(screen.getByRole('button', { name: /cloudflare-access/i }));
  expect(scrollToSpy).toHaveBeenCalledWith({ top: 0 });

  await user.click(screen.getByRole('button', { name: /Signing keys/i }));
  expect(scrollToSpy).toHaveBeenCalledTimes(2);

  // Returning to the first issuer also resets detail scroll.
  await user.click(screen.getByRole('button', { name: /gke-local/i }));
  expect(scrollToSpy).toHaveBeenCalledTimes(3);
});
