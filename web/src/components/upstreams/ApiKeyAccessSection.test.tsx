import type { UseMutationResult, UseQueryResult } from '@tanstack/react-query';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render as renderBare,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { type ComponentProps, type ReactElement, useState } from 'react';
import { Toaster, toast } from 'sonner';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import {
  ApiError,
  type ApiKeyAccess,
  type PreflightResponse,
} from '../../lib/api';
import { AuthSessionProvider } from '../../lib/authSession';
import type {
  UpdateUpstreamRequest,
  Upstream,
  UpstreamWorkspacesResult,
} from '../../lib/queries';
import * as queries from '../../lib/queries';
import {
  failedMutation,
  failedQuery,
  idleMutation,
  mutationContext,
  pendingMutation,
  pendingQuery,
  successQuery,
} from '../../lib/test-utils/hook-results';
import { createSdkTestAgent, createSdkUser } from '../../lib/test-utils/ui-sdk';
import { upstreamStatesOf } from '../../lib/test-utils/upstream-states';
import { ApiKeyAccessSection as Section } from './ApiKeyAccessSection';
import { EndpointRow } from './EndpointRow';

const render = (ui: ReactElement) =>
  renderBare(ui, {
    wrapper: ({ children }) => (
      <QueryClientProvider client={new QueryClient()}>
        {children}
      </QueryClientProvider>
    ),
  });

vi.mock('@tanstack/react-router', () => import('../../lib/test-utils/router'));

const VIEWER: ComponentProps<typeof AuthSessionProvider>['session'] = {
  authority: 'issuer',
  subject: 'viewer',
  kind: 'human',
  provider_id: 'access',
  auth_mode: 'external',
  mode: 'enforce',
  permissions: ['upstreams:read'],
  email: null,
  display_name: null,
  expires_at_unix_secs: null,
  catalog_epoch: 1,
  actor_id: 'viewer-id',
  actor_etag: 2,
  settings_etag: 3,
};

let shown: Upstream[] = [];
vi.mock('../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(shown),
}));

vi.mock('../../lib/queries', async () => {
  const actual = (await vi.importActual('../../lib/queries')) as typeof queries;
  return {
    ...actual,
    useRecheckApiKey: vi.fn(),
    useUpdateUpstream: vi.fn(),
    useUpdateUpstreamDestination: vi.fn(),
    useUpstreamWorkspaces: vi.fn(),
  };
});

const CHECKED_AT = Math.floor(Date.now() / 1000) - 3 * 3600;

const FULL: ApiKeyAccess = {
  verified: true,
  checked_at_unix_secs: CHECKED_AT,
  key_class: 'org_scoped',
  inference: 'ok',
  workspace: {
    mode: 'selected',
    id: 'wrkspc_01PreviewProd7c1e',
    name: 'Production',
  },
  workspace_list: 'ok',
  usage_report: 'ok',
  key_type: 'service_account',
  last_error: null,
};

function upstreamWith(
  access: ApiKeyAccess | null,
  baseUrl: string | null = null,
): Upstream {
  return {
    id: 'upstream-api-key',
    name: 'API Key Primary',
    kind: 'anthropic_api_key',
    enabled: true,
    spec_revision: 7,
    base_url: baseUrl,
    api_key_access: access,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
  };
}

// The hooks' result contracts; the mocks below must stay assignable to them.
type UpdateVariables = {
  id: string;
  body: UpdateUpstreamRequest;
  spec_revision: number;
};
type UpdateMutation = UseMutationResult<Upstream, Error, UpdateVariables>;
type RecheckMutation = UseMutationResult<PreflightResponse, Error, string>;

/** A `mutate` that settles with `updated` as the server's answer. */
const succeedWith =
  (updated: Upstream): UpdateMutation['mutate'] =>
  (vars, options) =>
    options?.onSuccess?.(updated, vars, undefined, mutationContext);

/** A `mutate` that fails with `error`. */
const failWith =
  (error: Error): UpdateMutation['mutate'] =>
  (vars, options) =>
    options?.onError?.(error, vars, undefined, mutationContext);

/** The section with the endpoint row the page gives it. */
function ApiKeyAccessSection(
  props: Omit<ComponentProps<typeof Section>, 'endpoint' | 'onEditEndpoint'>,
) {
  const [editing, setEditing] = useState(false);
  return (
    <Section
      {...props}
      endpoint={
        <EndpointRow
          upstream={props.upstream}
          editing={editing}
          onEditingChange={setEditing}
        />
      }
      onEditEndpoint={() => setEditing(true)}
    />
  );
}

const recheckMutate = vi.fn<RecheckMutation['mutate']>();
const onReplace = vi.fn();

beforeEach(() => {
  vi.clearAllMocks();
  shown = [];
  vi.mocked(queries.useRecheckApiKey).mockReturnValue(
    idleMutation({ mutate: recheckMutate }),
  );
  vi.mocked(queries.useUpdateUpstream).mockReturnValue(idleMutation());
  vi.mocked(queries.useUpdateUpstreamDestination).mockReturnValue(
    idleMutation(),
  );
  vi.mocked(queries.useUpstreamWorkspaces).mockReturnValue(pendingQuery());
});

afterEach(() => {
  cleanup();
  toast.dismiss();
});

function renderAccess(
  access: ApiKeyAccess | null,
  opts: { baseUrl?: string | null; stopped?: boolean } = {},
) {
  const upstream = upstreamWith(access, opts.baseUrl ?? null);
  shown = [upstream];
  render(
    <>
      <ApiKeyAccessSection
        upstream={upstream}
        onReplace={onReplace}
        usageReportsStopped={opts.stopped}
      />
      <Toaster />
    </>,
  );
  return screen.getByTestId('api-key-access');
}

describe('ApiKeyAccessSection header', () => {
  test('a Muse subscription key says which client can use it', () => {
    render(
      <ApiKeyAccessSection
        upstream={{
          ...upstreamWith({
            ...FULL,
            provider: 'muse',
            inference: 'subscription_only',
          }),
          kind: 'muse_api_key',
        }}
        onReplace={onReplace}
      />,
    );
    const section = screen.getByTestId('api-key-access');
    expect(within(section).getByRole('status').textContent).toBe(
      'Muse Code only',
    );
    expect(section.textContent).toContain(
      'Meta rejects this subscription key from other clients.',
    );
    expect(within(section).queryByText('Usage figures')).toBeNull();
    expect(within(section).queryByText('Workspace')).toBeNull();
  });

  test('summarizes the key and offers Re-check and Replace key', () => {
    const section = renderAccess(FULL);

    expect(section.textContent).toMatch(
      /^Connection.*Key typeService account key/,
    );
    expect(within(section).getByRole('status').textContent).toBe(
      'Accepted by Anthropic',
    );
    fireEvent.click(within(section).getByRole('button', { name: 'Re-check' }));
    expect(recheckMutate).toHaveBeenCalledWith('upstream-api-key');
    fireEvent.click(
      within(section).getByRole('button', { name: 'Replace key' }),
    );
    expect(onReplace).toHaveBeenCalledTimes(1);
  });

  test('falls back to the key class when the key type is unknown', () => {
    const section = renderAccess({ ...FULL, key_type: null });
    expect(section.textContent).toContain('Key typeAll workspaces key');
  });

  test('a never-checked key says so and offers Re-check, not its capabilities', () => {
    const section = renderAccess(null);
    expect(section.textContent).toContain('never checked');
    expect(within(section).getByRole('status').textContent).toBe(
      'Key not checked',
    );
    fireEvent.click(within(section).getByRole('button', { name: 'Re-check' }));
    expect(recheckMutate).toHaveBeenCalledWith('upstream-api-key');
    expect(within(section).queryByTestId('api-key-usage-mode')).toBeNull();
  });

  test('a rejected key explains the reason and offers Replace key', () => {
    const section = renderAccess({
      ...FULL,
      inference: 'denied',
      last_error: 'key_invalid',
    });
    expect(within(section).getByRole('status').textContent).toBe(
      'Key rejected',
    );
    expect(
      within(section).getByText(
        'Check for a typo or an expired or deleted key.',
      ),
    ).toBeDefined();
    fireEvent.click(
      within(section).getByRole('button', { name: 'Replace key' }),
    );
    expect(onReplace).toHaveBeenCalledTimes(1);
  });

  test('a missing key offers Add key and nothing to check', () => {
    const upstream = upstreamWith(null);
    upstream.status.last_apply_error =
      'anthropic api-key upstream missing api_key_ciphertext';
    shown = [upstream];
    render(<ApiKeyAccessSection upstream={upstream} onReplace={onReplace} />);
    expect(screen.getByRole('status').textContent).toBe('No key');
    expect(screen.queryByRole('button', { name: 'Re-check' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Add key' }));
    expect(onReplace).toHaveBeenCalledTimes(1);
  });

  test('a role that cannot fix a rejected key is told whom to ask', () => {
    const upstream = upstreamWith({ ...FULL, inference: 'denied' });
    shown = [upstream];
    render(
      <AuthSessionProvider session={VIEWER} refreshSession={async () => {}}>
        <ApiKeyAccessSection upstream={upstream} onReplace={onReplace} />
      </AuthSessionProvider>,
    );
    expect(
      screen.getByText('Ask someone who can edit upstreams to replace it.'),
    ).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Replace key' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Re-check' })).toBeNull();
  });
});

describe('ApiKeyAccessSection rows', () => {
  test('Endpoint and Workspace rows; the figures say themselves that they are reported', () => {
    const section = renderAccess(FULL);

    expect(
      within(section).getByTestId('upstream-endpoint-row').textContent,
    ).toContain('Anthropicdefault');
    expect(within(section).getByText('Production')).toBeDefined();
    expect(within(section).queryByTestId('api-key-usage-mode')).toBeNull();
    expect(within(section).queryByText(/Literal value/)).toBeNull();
    expect(within(section).queryByText('Workspace list')).toBeNull();
    expect(within(section).queryByText('Inference')).toBeNull();
  });

  test('workspace attribution says the figures are the whole workspace', () => {
    render(
      <ApiKeyAccessSection
        upstream={upstreamWith(FULL)}
        onReplace={onReplace}
        usageAttribution="workspace"
      />,
    );
    const usage = screen.getByTestId('api-key-usage-mode');
    expect(within(usage).getByText('For the whole workspace')).toBeDefined();
  });

  test('a bound key without a name shows its id; the fix replaces the key', () => {
    const section = renderAccess({
      ...FULL,
      key_class: 'workspace_bound',
      key_type: 'workspace',
      workspace: { mode: 'bound', id: 'wrkspc_01PreviewBound4f2a' },
      workspace_list: 'not_applicable',
      usage_report: 'not_applicable',
    });

    expect(
      within(section).getByText('wrkspc_01PreviewBound4f2a'),
    ).toBeDefined();
    expect(within(section).getByText('fixed by the key')).toBeDefined();
    expect(
      within(section).queryByRole('button', { name: 'Edit workspace' }),
    ).toBeNull();
    const usage = within(section).getByTestId('api-key-usage-mode');
    expect(usage.textContent).toContain('Estimated');
    expect(usage.textContent).toContain(
      'Replace it with an All workspaces key to get reported usage.',
    );
    fireEvent.click(
      within(usage).getByRole('button', {
        name: 'Replace it with an All workspaces key',
      }),
    );
    expect(onReplace).toHaveBeenCalledTimes(1);
  });

  test('a low org role links Console Members with Admin guidance and Re-check', () => {
    const section = renderAccess({ ...FULL, usage_report: 'denied' });
    const usage = within(section).getByTestId('api-key-usage-mode');
    expect(usage.textContent).toContain(
      'Set the linked account’s org role to Admin in Console',
    );
    expect(
      within(usage)
        .getByRole('link', {
          name: /Set the linked account’s org role to Admin in Console/,
        })
        .getAttribute('href'),
    ).toBe('https://platform.claude.com/settings/members');
  });

  test("a custom endpoint's fix opens the Endpoint editor", () => {
    const section = renderAccess(
      { ...FULL, usage_report: 'not_applicable' },
      { baseUrl: 'https://proxy.example.com' },
    );
    expect(
      within(section).getByText('https://proxy.example.com'),
    ).toBeDefined();
    const usage = within(section).getByTestId('api-key-usage-mode');
    expect(usage.textContent).toContain(
      "Use Anthropic's endpoint to get reported usage.",
    );
    fireEvent.click(
      within(usage).getByRole('button', { name: "Use Anthropic's endpoint" }),
    );
    expect(within(section).getByLabelText('Base URL')).toBeDefined();
  });

  test('a temporary report error offers Re-check inline', () => {
    const section = renderAccess({ ...FULL, usage_report: 'error' });
    const usage = within(section).getByTestId('api-key-usage-mode');
    expect(usage.textContent).toContain("Anthropic didn't answer");
    fireEvent.click(within(usage).getByRole('button', { name: 'Re-check' }));
    expect(recheckMutate).toHaveBeenCalledWith('upstream-api-key');
  });

  test('stopped reports are told beside the figures only', () => {
    const section = renderAccess(FULL, { stopped: true });
    expect(within(section).queryByTestId('api-key-usage-mode')).toBeNull();
  });

  test('a rejected key keeps Endpoint but hides Workspace and Usage data', () => {
    const section = renderAccess({ ...FULL, inference: 'denied' });
    expect(within(section).getByTestId('upstream-endpoint-row')).toBeDefined();
    expect(within(section).queryByTestId('api-key-usage-mode')).toBeNull();
    expect(within(section).queryByText('Production')).toBeNull();
  });

  test('an org key with no workspace asks for one and opens the editor', () => {
    const section = renderAccess({
      ...FULL,
      workspace: { mode: 'required' },
    });

    expect(
      within(section).getByText('choose the workspace requests are billed to'),
    ).toBeDefined();
    expect(within(section).getByText('Not chosen')).toBeDefined();
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    expect(
      within(section).queryByText(
        'choose the workspace requests are billed to',
      ),
    ).toBeNull();
    expect(
      within(section).getByRole('button', { name: 'Save workspace' }),
    ).toBeDefined();
  });

  test('Change opens the workspace editor', () => {
    const section = renderAccess(FULL);
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    expect(
      within(section).getByRole('button', { name: 'Cancel' }),
    ).toBeDefined();
  });

  test('Escape closes an unchanged workspace editor', () => {
    const section = renderAccess(FULL);
    const edit = () =>
      within(section).getByRole('button', { name: 'Edit workspace' });
    fireEvent.click(edit());
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    expect(
      within(section).queryByRole('button', { name: 'Cancel' }),
    ).toBeNull();
    expect(document.activeElement).toBe(edit());
  });

  test('a failed Undo still reports after the editor has closed', async () => {
    const error = vi.spyOn(toast, 'error');
    const mutateAsync = vi
      .fn<UpdateMutation['mutateAsync']>()
      .mockRejectedValue(new Error('conflict'));
    vi.mocked(queries.useUpdateUpstream).mockReturnValue(
      idleMutation({
        mutate: succeedWith({ ...upstreamWith(FULL), spec_revision: 8 }),
        mutateAsync,
      }),
    );
    // List denied: the editor takes a typed id.
    const section = renderAccess({ ...FULL, workspace_list: 'denied' });
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    fireEvent.change(within(section).getByLabelText('Workspace ID'), {
      target: { value: 'wrkspc_01Other' },
    });
    fireEvent.click(
      within(section).getByRole('button', { name: 'Save workspace' }),
    );

    // Saved: the editor is gone, the Undo toast remains.
    expect(within(section).queryByLabelText('Workspace ID')).toBeNull();
    fireEvent.click(
      await screen.findByRole('button', {
        name: /^Undo: Workspace for API Key Primary set to/,
      }),
    );

    await waitFor(() => expect(mutateAsync).toHaveBeenCalled());
    expect(mutateAsync).toHaveBeenCalledWith({
      id: 'upstream-api-key',
      body: { workspace_id: 'wrkspc_01PreviewProd7c1e' },
      spec_revision: 8,
    });
    await waitFor(() =>
      expect(error).toHaveBeenCalledWith(
        'Workspace for API Key Primary was not changed back',
        { description: undefined },
      ),
    );
  });
});

const CHECK_FAILED: ApiKeyAccess = {
  ...FULL,
  verified: false,
  key_class: 'unknown',
  key_type: null,
  inference: 'unverified',
  workspace_list: 'not_applicable',
  usage_report: 'not_applicable',
  last_error: 'probe_unreachable',
};

function mockUpdate(mutate: UpdateMutation['mutate']) {
  vi.mocked(queries.useUpdateUpstream).mockReturnValue(
    idleMutation({ mutate }),
  );
}

function mockWorkspaces(result: UseQueryResult<UpstreamWorkspacesResult>) {
  vi.mocked(queries.useUpstreamWorkspaces).mockReturnValue(result);
}

describe('UI-AC-01 Endpoint row in every state', () => {
  test.each<[string, ApiKeyAccess | null, string | null]>([
    ['verified', FULL, null],
    ['never checked', null, null],
    ['rejected', { ...FULL, inference: 'denied' }, null],
    ['check failed', CHECK_FAILED, null],
    ['custom URL', FULL, 'http://127.0.0.1:9080'],
  ])('%s: row 1 is the effective endpoint', (_l, access, baseUrl) => {
    const section = renderAccess(access, { baseUrl });
    const row = within(section).getByTestId('upstream-endpoint-row');
    const rows = section.querySelectorAll('[data-testid]');
    // Endpoint is the first testid'd row in the body.
    expect(
      [...rows].find((el) =>
        (el.getAttribute('data-testid') ?? '').endsWith('-row'),
      ),
    ).toBe(row);
    expect(
      within(row).getByRole('button', { name: 'Change endpoint' }),
    ).toBeDefined();
    if (baseUrl === null) {
      expect(row.textContent).toContain('Anthropicdefault');
    } else {
      const url = within(row).getByText(baseUrl);
      // Rendered as text, never a link.
      expect(url.closest('a')).toBeNull();
    }
  });
});

describe('UI-AC-07 Workspace row states', () => {
  test('id-only: the full id, plus Change', () => {
    const section = renderAccess({
      ...FULL,
      workspace: { mode: 'selected', id: 'wrkspc_01OnlyAnId9z9z' },
    });
    expect(within(section).getByText('wrkspc_01OnlyAnId9z9z')).toBeDefined();
    expect(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    ).toBeDefined();
  });
});

describe('UI-AC-08 Change workspace from the list', () => {
  test('pick another, Save re-probes, toast with Undo re-PUTs the previous id', async () => {
    const user = createSdkUser();
    const mutate = vi.fn(
      succeedWith({ ...upstreamWith(FULL), spec_revision: 8 }),
    );
    mockUpdate(mutate);
    mockWorkspaces(
      successQuery({
        status: 'ok',
        workspaces: [
          { id: 'wrkspc_01PreviewProd7c1e', name: 'Production' },
          { id: 'wrkspc_01Staging0b0b', name: 'Staging' },
          { id: 'wrkspc_01Sandbox0c0c', name: 'Sandbox' },
        ],
      }),
    );
    const section = renderAccess(FULL);
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    const picker = within(section).getByRole('combobox', { name: 'Workspace' });
    await user.sdk.act([
      { ref: 'Workspace', action: 'setValue', args: ['wrkspc_01Sandbox0c0c'] },
    ]);
    expect(picker.textContent).toContain('Sandbox');
    expect(mutate).not.toHaveBeenCalled();
    await user.click(picker);
    await user.click(await screen.findByRole('option', { name: /Staging/ }));
    fireEvent.click(
      within(section).getByRole('button', { name: 'Save workspace' }),
    );

    expect(mutate).toHaveBeenCalledWith(
      {
        id: 'upstream-api-key',
        body: { workspace_id: 'wrkspc_01Staging0b0b' },
        spec_revision: 7,
      },
      expect.anything(),
    );
    expect(
      await screen.findByRole('button', {
        name: 'Undo: Workspace for API Key Primary set to Staging',
      }),
    ).toBeDefined();
  });

  test('Save reads Checking… while the server re-probes', () => {
    vi.mocked(queries.useUpdateUpstream).mockReturnValue(
      pendingMutation({
        id: 'upstream-api-key',
        body: { workspace_id: 'wrkspc_01Other' },
        spec_revision: 7,
      }),
    );
    const section = renderAccess({ ...FULL, workspace_list: 'denied' });
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    expect(
      within(section).getByRole('button', { name: 'Checking…' }),
    ).toBeDefined();
  });

  test('first set from required: a plain success toast, no Undo', () => {
    const success = vi.spyOn(toast, 'success');
    mockUpdate(vi.fn(succeedWith(upstreamWith(FULL))));
    const section = renderAccess({
      ...FULL,
      workspace: { mode: 'required' },
      workspace_list: 'denied',
    });
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    fireEvent.change(within(section).getByLabelText('Workspace ID'), {
      target: { value: 'wrkspc_01New00aa' },
    });
    fireEvent.click(
      within(section).getByRole('button', { name: 'Save workspace' }),
    );
    expect(success).toHaveBeenCalledWith(
      'Workspace for API Key Primary set to wrkspc_…00aa',
    );
  });

  test('a refresh under an open editor keeps the opening revision: no silent overwrite', () => {
    const toastError = vi.spyOn(toast, 'error');
    const mutate = vi.fn(
      failWith(new ApiError(409, 'stale_revision', null, 'stale revision')),
    );
    mockUpdate(mutate);
    const a: ApiKeyAccess = {
      ...FULL,
      workspace: { mode: 'selected', id: 'wrkspc_01WorkspaceA0aa' },
      workspace_list: 'denied',
    };
    const view = render(
      <ApiKeyAccessSection
        upstream={{ ...upstreamWith(a), spec_revision: 1 }}
        onReplace={onReplace}
      />,
    );
    const section = screen.getByTestId('api-key-access');
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    // Another admin saved B; the upstream poll refreshes the pane's props.
    view.rerender(
      <ApiKeyAccessSection
        upstream={{
          ...upstreamWith({
            ...a,
            workspace: { mode: 'selected', id: 'wrkspc_01WorkspaceB0bb' },
          }),
          spec_revision: 2,
        }}
        onReplace={onReplace}
      />,
    );
    const input = within(section).getByLabelText('Workspace ID');
    expect((input as HTMLInputElement).value).toBe('wrkspc_01WorkspaceA0aa');
    fireEvent.click(
      within(section).getByRole('button', { name: 'Save workspace' }),
    );

    expect(mutate).toHaveBeenCalledTimes(1);
    expect(mutate).toHaveBeenCalledWith(
      {
        id: 'upstream-api-key',
        body: { workspace_id: 'wrkspc_01WorkspaceA0aa' },
        spec_revision: 1,
      },
      expect.anything(),
    );
    expect(within(section).getByRole('alert').textContent).toBe(
      'This upstream changed since you opened the editor. Cancel → open it again.',
    );
    // The draft stays for the admin to compare; nothing toasts.
    expect((input as HTMLInputElement).value).toBe('wrkspc_01WorkspaceA0aa');
    expect(toastError).not.toHaveBeenCalled();
  });
});

describe('UI-AC-09 manual workspace entry', () => {
  function openManual(baseUrl: string | null = null) {
    const section = renderAccess(
      { ...FULL, workspace_list: 'denied' },
      { baseUrl },
    );
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    const input = within(section).getByLabelText('Workspace ID');
    expect(document.activeElement).toBe(input);
    return { section, input };
  }

  test('a non-wrkspc_ id is refused locally with no request', () => {
    const mutate = vi.fn<UpdateMutation['mutate']>();
    mockUpdate(mutate);
    const { section, input } = openManual();
    fireEvent.change(input, { target: { value: 'ws_1' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(mutate).not.toHaveBeenCalled();
    expect(within(section).getByRole('alert').textContent).toBe(
      'Workspace IDs start with wrkspc_.',
    );
  });

  test('a save in flight holds the field: repeated Enter sends one PUT', () => {
    const mutate = vi.fn<UpdateMutation['mutate']>();
    // The hook goes pending once `mutate` runs and stays there (the server
    // has not answered), as the real mutation does between Enter presses.
    vi.mocked(queries.useUpdateUpstream).mockImplementation(() => {
      const [sent, setSent] = useState<UpdateVariables | null>(null);
      const send: UpdateMutation['mutate'] = (vars, options) => {
        mutate(vars, options);
        setSent(vars);
      };
      return sent
        ? pendingMutation(sent, { mutate: send })
        : idleMutation({ mutate: send });
    });
    const { section, input } = openManual();
    fireEvent.change(input, { target: { value: 'wrkspc_01New00aa' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.click(within(section).getByRole('button', { name: 'Checking…' }));
    expect(mutate).toHaveBeenCalledTimes(1);
    // Read-only, not disabled: the value and focus stay while it checks.
    const field = input as HTMLInputElement;
    expect(field.readOnly).toBe(true);
    expect(field.disabled).toBe(false);
    expect(field.getAttribute('aria-busy')).toBe('true');
    expect(field.value).toBe('wrkspc_01New00aa');
    expect(document.activeElement).toBe(input);
  });

  test.each<[string, number, string, string | null, string]>([
    [
      'not found',
      404,
      'workspace_not_found',
      null,
      "This key can't see workspace wrkspc_01Gone0000. Check the ID, or whether the key's account has access.",
    ],
    [
      'stored key rejected',
      400,
      'key_invalid',
      null,
      'Anthropic rejected the stored key. Replace it, then pick a workspace.',
    ],
    [
      'Anthropic unreachable',
      502,
      'probe_unreachable',
      null,
      "Couldn't reach Anthropic. Save again to check the workspace.",
    ],
    [
      'custom endpoint unreachable',
      504,
      'probe_unreachable',
      'https://proxy.example.com',
      "Couldn't reach your endpoint. Save again to check the workspace.",
    ],
  ])('%s: one inline alert, no toast', (_l, status, code, baseUrl, text) => {
    const toastError = vi.spyOn(toast, 'error');
    mockUpdate(
      vi.fn(failWith(new ApiError(status, code, null, 'server text'))),
    );
    const { section, input } = openManual(baseUrl);
    fireEvent.change(input, { target: { value: 'wrkspc_01Gone0000' } });
    fireEvent.click(
      within(section).getByRole('button', { name: 'Save workspace' }),
    );
    const alerts = within(section).getAllByRole('alert');
    expect(alerts).toHaveLength(1);
    expect(alerts[0]?.textContent).toBe(text);
    // The value stays for a retry.
    expect((input as HTMLInputElement).value).toBe('wrkspc_01Gone0000');
    expect(toastError).not.toHaveBeenCalled();
  });
});

describe('UI-AC-10 workspace list outcomes', () => {
  function openEditor(): HTMLElement {
    const section = renderAccess(FULL);
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    return section;
  }

  test('403 workspace_list_denied: manual mode with the denied line', () => {
    mockWorkspaces(successQuery({ status: 'denied' }));
    const section = openEditor();
    expect(within(section).getByLabelText('Workspace ID')).toBeDefined();
    expect(section.textContent).toContain(
      "This key's account lacks the role to list workspaces.",
    );
  });

  test('403 non_anthropic_base_url: manual mode with the not-applicable line', () => {
    mockWorkspaces(successQuery({ status: 'not_applicable' }));
    const section = openEditor();
    expect(within(section).getByLabelText('Workspace ID')).toBeDefined();
    expect(section.textContent).toContain(
      'Workspace lists need api.anthropic.com. Paste the ID instead.',
    );
  });

  test('5xx: a warning alert with Retry and Enter ID, no toast', () => {
    const toastError = vi.spyOn(toast, 'error');
    const refetch =
      vi.fn<UseQueryResult<UpstreamWorkspacesResult>['refetch']>();
    mockWorkspaces(
      failedQuery(new ApiError(502, 'probe_unreachable', null, 'Bad gateway'), {
        refetch,
      }),
    );
    const section = openEditor();
    const alert = within(section).getByRole('alert');
    expect(alert.textContent).toContain('Could not load workspaces');
    fireEvent.click(within(alert).getByRole('button', { name: 'Retry' }));
    expect(refetch).toHaveBeenCalledTimes(1);
    fireEvent.click(within(section).getByRole('button', { name: 'Enter ID' }));
    expect(within(section).getByLabelText('Workspace ID')).toBeDefined();
    expect(toastError).not.toHaveBeenCalled();
  });
});

describe('UI-AC-11 an org-scoped key cannot clear its workspace', () => {
  test('the editor has no clear path and never sends clear_workspace_id', () => {
    const mutate = vi.fn<UpdateMutation['mutate']>();
    mockUpdate(mutate);
    const section = renderAccess({ ...FULL, workspace_list: 'denied' });
    fireEvent.click(
      within(section).getByRole('button', { name: 'Edit workspace' }),
    );
    const input = within(section).getByLabelText('Workspace ID');
    fireEvent.change(input, { target: { value: '' } });
    expect(
      within(section)
        .getByRole('button', { name: 'Save workspace' })
        .hasAttribute('disabled'),
    ).toBe(true);
    expect(
      within(section).queryByRole('button', { name: /clear/i }),
    ).toBeNull();
    fireEvent.keyDown(input, { key: 'Enter' });
    for (const [vars] of mutate.mock.calls) {
      expect(JSON.stringify(vars)).not.toContain('clear_workspace_id');
    }
  });
});

describe('UI-AC-12 / UI-AC-13 Usage data modes and tones', () => {
  test('the error nudge hides its Re-check link while a re-check is pending', async () => {
    const agent = createSdkTestAgent();
    vi.mocked(queries.useRecheckApiKey).mockReturnValue(
      pendingMutation('upstream-api-key', { mutate: recheckMutate }),
    );
    const section = renderAccess({ ...FULL, usage_report: 'error' });
    const usage = within(section).getByTestId('api-key-usage-mode');
    expect(usage.textContent).toContain("Anthropic didn't answer");
    expect(
      within(usage).queryByRole('button', { name: 'Re-check' }),
    ).toBeNull();
    expect(agent.snapshot()).toContainEqual(
      expect.objectContaining({
        component: 'button',
        label: 'Checking…',
        disabled: true,
      }),
    );

    await agent.act([{ ref: 'Replace key', action: 'press' }]);
    expect(onReplace).toHaveBeenCalledTimes(1);
    expect(recheckMutate).not.toHaveBeenCalled();
  });
});

test('a failed check shows no capabilities', () => {
  const section = renderAccess(CHECK_FAILED);
  expect(section.textContent).toContain('last tried');
  expect(within(section).getByTestId('upstream-endpoint-row')).toBeDefined();
  expect(within(section).queryByText('Workspace')).toBeNull();
  expect(within(section).queryByTestId('api-key-usage-mode')).toBeNull();
});

describe('UI-AC-16 header Re-check failure', () => {
  test('one alert at the top of the Access body, no toast', () => {
    const toastError = vi.spyOn(toast, 'error');
    vi.mocked(queries.useRecheckApiKey).mockReturnValue(
      failedMutation(
        new ApiError(504, 'probe_unreachable', null, 'timed out'),
        'upstream-api-key',
        { mutate: recheckMutate },
      ),
    );
    const section = renderAccess(FULL);
    const alerts = within(section).getAllByRole('alert');
    expect(alerts).toHaveLength(1);
    expect(alerts[0]?.textContent).toBe('The check did not run. timed out');
    // First in the body: before the Endpoint row.
    expect(
      alerts[0]?.compareDocumentPosition(
        within(section).getByTestId('upstream-endpoint-row'),
      ),
    ).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    expect(toastError).not.toHaveBeenCalled();
  });
});

describe('UI-AC-17 endpoint change outcomes', () => {
  test('a key accepted by a custom endpoint is not called accepted by Anthropic', () => {
    const section = renderAccess(
      {
        ...FULL,
        workspace_list: 'not_applicable',
        usage_report: 'not_applicable',
      },
      { baseUrl: 'http://127.0.0.1:9080' },
    );
    expect(within(section).getByRole('status').textContent).toBe(
      'Accepted by your endpoint',
    );
  });

  test('back on the default endpoint, the figures are no longer estimated', () => {
    const view = render(
      <ApiKeyAccessSection
        upstream={upstreamWith(
          { ...FULL, usage_report: 'not_applicable' },
          'http://127.0.0.1:9080',
        )}
        onReplace={onReplace}
      />,
    );
    view.rerender(
      <ApiKeyAccessSection
        upstream={upstreamWith(FULL)}
        onReplace={onReplace}
      />,
    );
    expect(screen.queryByTestId('api-key-usage-mode')).toBeNull();
    expect(screen.getByText('Production')).toBeDefined();
  });
});

describe('ApiKeyAccessSection provider-native access', () => {
  function renderProvider(
    kind: 'openai_api_key' | 'gemini_api_key',
    access: Partial<ApiKeyAccess> = {},
  ) {
    render(
      <ApiKeyAccessSection
        upstream={{
          ...upstreamWith({
            ...FULL,
            provider: kind === 'openai_api_key' ? 'openai' : 'gemini',
            project_id:
              kind === 'openai_api_key'
                ? 'proj-production'
                : 'gemini-production',
            project_source: 'configured',
            provider_report_state:
              kind === 'openai_api_key' ? 'not_configured' : 'not_applicable',
            ...access,
          }),
          kind,
        }}
        onReplace={onReplace}
        workspaceEditing
      />,
    );
    return screen.getByTestId('api-key-access');
  }

  test('an OpenAI key shows its confirmed project', () => {
    const section = renderProvider('openai_api_key', {
      provider_report_state: 'reported',
      project_source: 'admin_resolved',
    });
    expect(within(section).getByText('proj-production')).toBeDefined();
    expect(within(section).getByText('confirmed by OpenAI')).toBeDefined();
    expect(within(section).getByRole('status').textContent).toBe(
      'Accepted by OpenAI',
    );
    expect(within(section).queryByTestId('api-key-usage-mode')).toBeNull();
    expect(section.textContent).not.toContain('Anthropic');
    expect(within(section).queryByText('Workspace')).toBeNull();
    expect(queries.useUpstreamWorkspaces).not.toHaveBeenCalled();
  });

  test('an accepted OpenAI key does not pass for access to usage reports', () => {
    const section = renderProvider('openai_api_key');
    expect(within(section).getByText('not checked')).toBeDefined();
    const usage = within(section).getByTestId('api-key-usage-mode').textContent;
    expect(usage).toContain('Estimated');
    expect(usage).toContain(
      'OpenAI only reports usage to an organization admin key.',
    );
  });

  test('a Gemini key says that it has no usage reports', () => {
    const section = renderProvider('gemini_api_key', {
      provider_report_state: 'unavailable',
    });
    expect(within(section).getByText('gemini-production')).toBeDefined();
    const usage = within(section).getByTestId('api-key-usage-mode').textContent;
    expect(usage).toContain('Estimated');
    expect(usage).toContain('Google AI Studio keys have no usage reports.');
    expect(section.textContent).not.toContain('Anthropic');
  });

  test('raw report metadata from the server is never shown', () => {
    const section = renderProvider('gemini_api_key', {
      project_source: undefined,
      provider_report_state: undefined,
      provider_report_status_metadata:
        '{"upstream_url":"https://private.example","raw_headers":"redacted"}',
    });
    expect(section.textContent).not.toContain('private.example');
    expect(section.textContent).not.toContain('raw_headers');
  });

  test.each(['openai_api_key', 'gemini_api_key'] as const)(
    '%s keeps Re-check and Replace available when the serving key is rejected',
    (kind) => {
      const section = renderProvider(kind, { inference: 'denied' });
      expect(within(section).getByRole('status').textContent).toBe(
        'Key rejected',
      );
      fireEvent.click(
        within(section).getByRole('button', { name: 'Re-check' }),
      );
      fireEvent.click(
        within(section).getByRole('button', { name: 'Replace key' }),
      );
      expect(recheckMutate).toHaveBeenCalledWith('upstream-api-key');
      expect(onReplace).toHaveBeenCalledTimes(1);
    },
  );
});
