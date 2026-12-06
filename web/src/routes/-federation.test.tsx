import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ApiError } from '../lib/api';
import * as queries from '../lib/queries';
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
      ...rest
    }: {
      children: React.ReactNode;
      to: string;
      [key: string]: unknown;
    }) => (
      <a href={to} {...rest}>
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
  expect(screen.getByText('No mapping rules')).toBeDefined();
  expect(
    screen.getByText('No federated external identities yet'),
  ).toBeDefined();
  expect(
    screen.getByText('No federated signing keys minted yet'),
  ).toBeDefined();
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

  // 409 conflict on editing issuer shows banner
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

  const editButtons = screen.getAllByRole('button', { name: 'Edit' });
  fireEvent.click(editButtons[1] as HTMLElement);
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
        'conflict',
        {
          message: 'federation issuer revision conflict; current revision is 2',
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

test('omits untouched group matchers on rule rename and preserves commas when adding discrete groups', async () => {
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

  // 1. Clicking the "groups any" label does NOT trigger a remove-group button,
  //    and renaming without touching groups_any omits groups_any from PATCH body.
  const editButtons = screen.getAllByRole('button', { name: 'Edit' });
  fireEvent.click(editButtons[1] as HTMLElement);
  fireEvent.click(screen.getByText('groups any'));
  expect(screen.getByLabelText(`Remove group ${dnGroup}`)).toBeDefined();
  fireEvent.change(screen.getByDisplayValue('Original DN Rule'), {
    target: { value: 'Renamed DN Rule' },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Save rule' }));

  await waitFor(() => expect(updateRuleMutateAsync).toHaveBeenCalledTimes(1));
  const firstCall = updateRuleMutateAsync.mock.calls[0]?.[0];
  expect(firstCall?.body?.name).toBe('Renamed DN Rule');
  expect(firstCall?.body?.match_claims?.groups_any).toBeUndefined();

  // 2. Add a group containing commas via the discrete group input -> stored as a single intact element.
  fireEvent.click(
    screen.getAllByRole('button', { name: 'Edit' })[1] as HTMLElement,
  );
  fireEvent.change(
    screen.getByPlaceholderText('CN=Engineering,OU=Groups,DC=example,DC=com'),
    {
      target: { value: extraGroup },
    },
  );
  fireEvent.click(screen.getByRole('button', { name: 'Add group' }));
  fireEvent.click(screen.getByRole('button', { name: 'Save rule' }));

  await waitFor(() => expect(updateRuleMutateAsync).toHaveBeenCalledTimes(2));
  const secondCall = updateRuleMutateAsync.mock.calls[1]?.[0];
  expect(secondCall?.body?.match_claims?.groups_any).toEqual([
    dnGroup,
    extraGroup,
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
  expect(connectLink.getAttribute('href')).toBe('/connect');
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

test('suppresses Empty/zero claims on error, keeps unfiltered rule total, and refetches on Configuration handoff', async () => {
  const refetchIssuers = vi.fn().mockResolvedValue(undefined);
  const refetchRules = vi.fn().mockResolvedValue(undefined);
  const refetchIdentities = vi.fn().mockResolvedValue(undefined);
  const refetchKeys = vi.fn().mockResolvedValue(undefined);
  const refetchPrincipals = vi.fn().mockResolvedValue(undefined);

  const makeRule = (id: string, issuerId: string, name: string) => ({
    id,
    issuer_id: issuerId,
    name,
    match_claims: {
      email_domain: 'example.com',
      allow_unverified_email: false,
    },
    mapping_mode: 'jit_human' as const,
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
  });

  // 1. Issuer load error suppresses both Configuration `Empty` badge and setup empty text.
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: undefined,
    isLoading: false,
    isError: true,
    error: new Error('network error'),
    refetch: refetchIssuers,
  } as never);
  vi.mocked(queries.useFederationRules).mockImplementation(((
    issuerId?: string,
  ) => ({
    data: issuerId
      ? { rules: [makeRule('rule_1', 'fdis_1', 'Google Rule')] }
      : {
          rules: [
            makeRule('rule_1', 'fdis_1', 'Google Rule'),
            makeRule('rule_2', 'fdis_2', 'Okta Rule'),
          ],
        },
    isLoading: false,
    isError: false,
    refetch: refetchRules,
  })) as never);
  vi.mocked(queries.useFederationIdentities).mockReturnValue({
    data: { identities: [] },
    isLoading: false,
    refetch: refetchIdentities,
  } as never);
  vi.mocked(queries.useFederationSigningKeys).mockReturnValue({
    data: { signing_keys: [] },
    isLoading: false,
    refetch: refetchKeys,
  } as never);
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: { principals: [] },
    isLoading: false,
    refetch: refetchPrincipals,
  } as never);

  routeMocks.search = { tab: 'setup' };
  const { unmount } = renderPage();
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
  unmount();

  // 3. Filtering rules to one issuer on Configuration keeps unfiltered rule total in Automated setup.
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
      ],
    },
    isLoading: false,
    isError: false,
    refetch: refetchIssuers,
  } as never);
  routeMocks.search = {};
  const user = userEvent.setup();
  renderPage();

  // Filter rules to Google only (filtered response has 1 rule)
  await user.click(
    screen.getByRole('combobox', { name: 'Filter rules by issuer' }),
  );
  await user.click(await screen.findByRole('option', { name: 'Google' }));
  await waitFor(() => {
    expect(screen.queryByText('Okta Rule')).toBeNull();
  });

  // Switch to Automated setup -> Live state still reports unfiltered 2 rules.
  await user.click(screen.getByRole('tab', { name: 'Automated setup' }));
  expect(
    screen.getByText('Live state: 2 issuers · 2 rules currently registered.'),
  ).toBeDefined();
});
