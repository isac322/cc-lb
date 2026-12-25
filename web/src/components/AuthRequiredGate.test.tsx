// @vitest-environment jsdom
import { act, cleanup, render, screen, within } from '@testing-library/react';
import { observe } from '@ui-sdk/core/observe';
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  onTestFinished,
  vi,
} from 'vitest';
import type { ConfigEditorResponse } from '../lib/api';
import { AUTH_TOKEN_KEY } from '../lib/auth';
import { useAuthSessionContext } from '../lib/authSession';
import { qk } from '../lib/queries';
import { queryClient } from '../lib/queryClient';
import { renderRouted } from '../lib/test-utils/routed';
import { ENROLLED_SESSION_POLICY } from '../lib/test-utils/sessionPolicy';
import { createSdkUser } from '../lib/test-utils/ui-sdk';
import { upstreamStatesOf } from '../lib/test-utils/upstream-states';
import { clearViewAsRoleId, setViewAsRoleId } from '../lib/viewAsRole';
import { AuthRequiredGate } from './AuthRequiredGate';
import { currentDraft } from './settings-config/draftState';
import {
  adoptServerVersion,
  discardEdits,
  replaceSecret,
} from './settings-config/draftStore';
import { RequestEventInspector } from './ui/RequestEventDrawer';

vi.mock('../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(),
}));

function SessionConsumer() {
  const session = useAuthSessionContext();
  return (
    <span>
      {session ? `${session.subject}:${session.auth_mode}` : 'no session'}
    </span>
  );
}

function unauthorizedResponse(authMode: 'static_token' | 'external') {
  return new Response(
    JSON.stringify({
      error: 'unauthorized',
      auth_mode: authMode,
    }),
    {
      status: 401,
      headers: { 'Content-Type': 'application/json' },
    },
  );
}

describe('AuthRequiredGate', () => {
  beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
  });

  afterEach(() => {
    cleanup();
    queryClient.clear();
    localStorage.clear();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it('renders protected content with the authenticated session context', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        new Response(
          JSON.stringify({
            authority: 'https://access.example.com',
            subject: 'alice',
            kind: 'human',
            provider_id: 'cloudflare',
            email: 'alice@example.com',
            display_name: 'Alice',
            ...ENROLLED_SESSION_POLICY,
            expires_at_unix_secs: 2_000_000_000,
            auth_mode: 'external',
          }),
          {
            status: 200,
            headers: { 'Content-Type': 'application/json' },
          },
        ),
      ),
    );

    render(
      <AuthRequiredGate>
        <div>Protected content</div>
        <SessionConsumer />
      </AuthRequiredGate>,
    );

    expect(await screen.findByText('Protected content')).toBeDefined();
    expect(screen.getByText('alice:external')).toBeDefined();
  });

  it('sends X-CC-LB-View-As-Role and recovers if the viewed role is deleted', async () => {
    setViewAsRoleId('deleted-role');
    const seenHeaders: Array<string | null> = [];
    const fetchMock = vi.fn(
      async (_input: RequestInfo | URL, init?: RequestInit) => {
        const headers = new Headers(init?.headers);
        const roleHeader = headers.get('X-CC-LB-View-As-Role');
        seenHeaders.push(roleHeader);
        if (roleHeader === 'deleted-role') {
          return new Response(
            JSON.stringify({
              error: 'rbac_not_found',
              message: 'The requested view-as role does not exist.',
            }),
            { status: 404, headers: { 'content-type': 'application/json' } },
          );
        }
        return Response.json({
          authority: 'https://access.example.com',
          subject: 'alice',
          kind: 'human',
          provider_id: 'cloudflare',
          email: 'alice@example.com',
          display_name: 'Alice',
          ...ENROLLED_SESSION_POLICY,
          expires_at_unix_secs: null,
          auth_mode: 'external',
          view_as: null,
        });
      },
    );
    vi.stubGlobal('fetch', fetchMock);

    render(
      <AuthRequiredGate>
        <SessionConsumer />
      </AuthRequiredGate>,
    );

    expect(await screen.findByText('alice:external')).toBeDefined();
    expect(seenHeaders).toEqual(['deleted-role', null]);
    clearViewAsRoleId();
  });

  it('evicts cached request-event details when focus refresh revokes request_events:get', async () => {
    let mayReadDetail = true;
    vi.stubGlobal(
      'fetch',
      vi.fn(async () =>
        Response.json({
          authority: 'https://access.example.com',
          subject: 'alice',
          kind: 'human',
          provider_id: 'cloudflare',
          email: null,
          display_name: null,
          ...ENROLLED_SESSION_POLICY,
          mode: 'enforce',
          permissions: mayReadDetail
            ? ['request_events:list', 'request_events:get']
            : ['request_events:list'],
          expires_at_unix_secs: null,
          auth_mode: 'external',
          view_as: {
            role_id: 'role-dev',
            role_name: 'Developer',
            role_kind: 'custom',
          },
        }),
      ),
    );
    // The panel opens once its frame has a width.
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(0, 0, 1280, 800),
    );
    const slimRow = {
      event_id: 'evt-1',
      request_id: 'req-1',
      ts: 1718553120,
      ts_ms: 1718553120000,
      status: 502,
      duration_ms: 100,
      _phase: 'final' as const,
    };
    queryClient.setQueryData(['request-event-detail', 'evt-1'], {
      ...slimRow,
      upstream_error_message: 'secret-detail-payload',
    });
    renderRouted(
      <AuthRequiredGate>
        <SessionConsumer />
        <RequestEventInspector
          event={slimRow}
          principalName={null}
          onClose={() => {}}
        />
      </AuthRequiredGate>,
      queryClient,
    );
    await screen.findByText('secret-detail-payload');

    mayReadDetail = false;
    act(() => {
      window.dispatchEvent(new FocusEvent('focus'));
    });
    await vi.waitFor(() =>
      expect(screen.queryByText('secret-detail-payload')).toBeNull(),
    );
    expect(screen.getByText('Permission required')).toBeDefined();
    expect(
      queryClient.getQueryData(['request-event-detail', 'evt-1']),
    ).toBeUndefined();
  });

  it('evicts OAuth inventory and detail when account permission is revoked or the session ends', async () => {
    let mayReadAccount = true;
    let signedOut = false;
    const fetchMock = vi.fn(async () =>
      signedOut
        ? unauthorizedResponse('external')
        : Response.json({
            authority: 'https://access.example.com',
            subject: 'alice',
            kind: 'human',
            provider_id: 'cloudflare',
            email: null,
            display_name: null,
            ...ENROLLED_SESSION_POLICY,
            mode: 'enforce',
            permissions: mayReadAccount
              ? ['upstreams:read', 'upstreams:read_account']
              : ['upstreams:read'],
            expires_at_unix_secs: null,
            auth_mode: 'external',
          }),
    );
    vi.stubGlobal('fetch', fetchMock);
    render(
      <AuthRequiredGate>
        <SessionConsumer />
      </AuthRequiredGate>,
    );
    await screen.findByText('alice:external');

    const detail = qk.upstreamOauthStatus('oauth-1');
    const metadata = qk.upstreamSubscriptionMetadata('oauth-1');
    const seedCache = () => {
      queryClient.setQueryData(qk.upstreams, {
        upstreams: [
          {
            oauth_reconnect: { status: 'active' },
            subscription_plan: { plan: 'pro' },
          },
        ],
      });
      queryClient.setQueryData(detail, { status: 'active' });
      queryClient.setQueryData(metadata, {
        account_email: 'alice@example.test',
      });
      queryClient.setQueryData(qk.status, { version: 'unrelated' });
    };
    seedCache();
    mayReadAccount = false;
    act(() => {
      window.dispatchEvent(new FocusEvent('focus'));
    });
    await vi.waitFor(() =>
      expect(queryClient.getQueryData(qk.upstreams)).toBeUndefined(),
    );
    expect(queryClient.getQueryData(detail)).toBeUndefined();
    expect(queryClient.getQueryData(metadata)).toBeUndefined();
    expect(queryClient.getQueryData(qk.status)).toEqual({
      version: 'unrelated',
    });
    expect(screen.getByText('alice:external')).toBeDefined();

    seedCache();
    signedOut = true;
    act(() => {
      window.dispatchEvent(new FocusEvent('focus'));
    });
    await screen.findByRole('heading', {
      name: 'External authentication required',
    });
    expect(screen.queryByText('alice:external')).toBeNull();
    expect(queryClient.getQueryData(qk.upstreams)).toBeUndefined();
    expect(queryClient.getQueryData(detail)).toBeUndefined();
    expect(queryClient.getQueryData(metadata)).toBeUndefined();
  });

  it.each(['signs out', 'is replaced by someone else'])(
    'forgets settings edits and typed secrets when the person %s',
    async (how) => {
      let answer = () => session('alice');
      const session = (subject: string) =>
        Response.json({
          authority: 'https://access.example.com',
          subject,
          kind: 'human',
          provider_id: 'cloudflare',
          email: null,
          display_name: null,
          ...ENROLLED_SESSION_POLICY,
          expires_at_unix_secs: null,
          auth_mode: 'external',
        });
      vi.stubGlobal(
        'fetch',
        vi.fn(async () => answer()),
      );
      render(
        <AuthRequiredGate>
          <input aria-label="Half-filled form" />
          <SessionConsumer />
        </AuthRequiredGate>,
      );
      await screen.findByText('alice:external');
      const field = screen.getByRole<HTMLInputElement>('textbox');
      field.value = 'typed by alice';

      const editor = {
        draft: null,
        file_config: { storage: { kind: 'postgres' } },
        revision: 1,
        saved_at_unix_secs: null,
      } as Partial<ConfigEditorResponse> as ConfigEditorResponse;
      adoptServerVersion(editor);
      replaceSecret('storage.url', 'postgres://alice:secret@db.example.com/x');
      const undo = discardEdits(editor);
      replaceSecret('storage.url', 'postgres://alice:secret@db.example.com/x');

      // A refresh for the same person keeps the work.
      await act(async () => {
        window.dispatchEvent(new FocusEvent('focus'));
      });
      expect(currentDraft()?.replacements['storage.url']).toContain('secret');
      expect(screen.getByRole<HTMLInputElement>('textbox').value).toBe(
        'typed by alice',
      );

      answer =
        how === 'signs out'
          ? () => unauthorizedResponse('external')
          : () => session('bob');
      await act(async () => {
        window.dispatchEvent(new FocusEvent('focus'));
      });
      await vi.waitFor(() =>
        expect(screen.queryByText('alice:external')).toBeNull(),
      );
      expect(currentDraft()).toBeNull();
      expect(screen.queryByRole<HTMLInputElement>('textbox')?.value ?? '').toBe(
        '',
      );

      // The Undo of an earlier discard cannot bring them back either.
      adoptServerVersion(editor);
      expect(undo()).toBe(false);
      expect(currentDraft()?.replacements['storage.url']).toBeNull();
    },
  );

  it('tells a disabled person their access is disabled instead of offering a retry', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        new Response(
          JSON.stringify({
            error: 'actor_disabled',
            message: 'The target actor is disabled.',
            details: null,
          }),
          { status: 403, headers: { 'Content-Type': 'application/json' } },
        ),
      ),
    );

    render(
      <AuthRequiredGate>
        <div>Protected content</div>
      </AuthRequiredGate>,
    );

    expect(await screen.findByText('Admin access disabled')).toBeDefined();
    expect(screen.queryByText('Unable to verify admin session')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
    expect(screen.queryByText('Protected content')).toBeNull();
  });

  it('renders the token form when the session is unauthorized and no token is stored', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        new Response(
          JSON.stringify({
            error: 'unauthorized',
            auth_mode: 'static_token',
          }),
          {
            status: 401,
            headers: { 'Content-Type': 'application/json' },
          },
        ),
      ),
    );

    render(
      <AuthRequiredGate>
        <div>Protected content</div>
      </AuthRequiredGate>,
    );

    expect(
      await screen.findByRole('heading', { name: 'Admin token required' }),
    ).toBeDefined();
    expect(screen.getByLabelText('Bearer token')).toBeDefined();
    expect(screen.getByRole('button', { name: 'Sign in' })).toBeDefined();
    expect(screen.queryByText('Protected content')).toBeNull();
  });

  it('shows feedback when a submitted token is rejected', async () => {
    const user = createSdkUser();
    const redactions: boolean[] = [];
    onTestFinished(
      observe((change) => {
        if (change.component === 'input' && change.key === 'value') {
          redactions.push(
            change.value === '[redacted]' && change.previous === '[redacted]',
          );
        }
      }),
    );
    vi.stubGlobal(
      'fetch',
      vi.fn().mockImplementation(() => unauthorizedResponse('static_token')),
    );

    const { container } = render(
      <AuthRequiredGate>
        <div>Protected content</div>
      </AuthRequiredGate>,
    );

    const gate = within(container);
    const input = await gate.findByLabelText('Bearer token');
    const signIn = gate.getByRole('button', {
      name: 'Sign in',
    }) as HTMLButtonElement;
    expect(signIn.disabled).toBe(true);
    await user.type(input, 'wrong-token');
    expect(signIn.disabled).toBe(false);
    const [token] = await user.sdk.query({
      kind: 'input',
      text: 'Bearer token',
    });
    expect(token?.value === '[redacted]').toBe(true);
    expect(redactions.length).toBeGreaterThan(0);
    expect(redactions.every(Boolean)).toBe(true);
    await user.click(signIn);

    // The SDK also announces errors in a live region outside the gate.
    const error = await gate.findByText('Admin token was rejected');
    expect(error).toBeDefined();
    expect(input.getAttribute('aria-invalid')).toBe('true');
    expect(input.getAttribute('aria-describedby')?.split(/\s+/)).toContain(
      error.id,
    );
    expect(document.activeElement).toBe(input);
    expect(screen.queryByText('Protected content')).toBeNull();

    await user.type(input, 'new-token');
    expect(gate.queryByText('Admin token was rejected')).toBeNull();
    expect(input.getAttribute('aria-invalid')).not.toBe('true');
    expect(
      input.getAttribute('aria-describedby')?.split(/\s+/) ?? [],
    ).not.toContain(error.id);
  });

  it('explains a rejected saved token instead of the first-visit prompt', async () => {
    localStorage.setItem(AUTH_TOKEN_KEY, 'rotated-token');
    vi.stubGlobal(
      'fetch',
      vi.fn().mockImplementation(() => unauthorizedResponse('static_token')),
    );

    const { container } = render(
      <AuthRequiredGate>
        <div>Protected content</div>
      </AuthRequiredGate>,
    );

    expect(
      await screen.findByRole('heading', {
        name: 'Saved admin token was rejected',
      }),
    ).toBeDefined();
    expect(screen.getByText(/may have been rotated/)).toBeDefined();
    const gate = within(container);
    const error = gate.getByText('Saved token no longer works');
    const input = gate.getByLabelText('Bearer token');
    expect(input.getAttribute('aria-describedby')?.split(/\s+/)).toContain(
      error.id,
    );
    expect(input).toBeInstanceOf(HTMLInputElement);
    expect((input as HTMLInputElement).value).toBe('');
    expect(document.activeElement).toBe(input);
    expect(
      screen.queryByRole('heading', { name: 'Admin token required' }),
    ).toBeNull();
    expect(localStorage.getItem(AUTH_TOKEN_KEY)).toBeNull();
  });

  it('recovers a mixed-mode session by removing a stale local token and retrying once', async () => {
    localStorage.setItem(AUTH_TOKEN_KEY, 'stale-token');
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            error: 'unauthorized',
            auth_mode: 'external',
          }),
          {
            status: 401,
            headers: { 'Content-Type': 'application/json' },
          },
        ),
      )
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            authority: 'https://access.example.com',
            subject: 'alice',
            kind: 'human',
            provider_id: 'cloudflare',
            email: 'alice@example.com',
            display_name: 'Alice',
            ...ENROLLED_SESSION_POLICY,
            expires_at_unix_secs: 2_000_000_000,
            auth_mode: 'external',
          }),
          {
            status: 200,
            headers: { 'Content-Type': 'application/json' },
          },
        ),
      );
    vi.stubGlobal('fetch', fetchMock);

    render(
      <AuthRequiredGate>
        <div>Protected content</div>
      </AuthRequiredGate>,
    );

    expect(await screen.findByText('Protected content')).toBeDefined();
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(
      new Headers(fetchMock.mock.calls[0]?.[1]?.headers).get('Authorization'),
    ).toBe('Bearer stale-token');
    expect(
      new Headers(fetchMock.mock.calls[1]?.[1]?.headers).has('Authorization'),
    ).toBe(false);
    expect(localStorage.getItem(AUTH_TOKEN_KEY)).toBeNull();
    expect(
      screen.queryByRole('heading', { name: 'Admin token required' }),
    ).toBeNull();
  });

  it('stops after one token-free external retry and never shows the token form', async () => {
    localStorage.setItem(AUTH_TOKEN_KEY, 'stale-token');
    const fetchMock = vi
      .fn()
      .mockImplementation(() => unauthorizedResponse('external'));
    vi.stubGlobal('fetch', fetchMock);

    render(
      <AuthRequiredGate>
        <div>Protected content</div>
      </AuthRequiredGate>,
    );

    expect(
      await screen.findByRole('heading', {
        name: 'External authentication required',
      }),
    ).toBeDefined();
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(
      new Headers(fetchMock.mock.calls[0]?.[1]?.headers).get('Authorization'),
    ).toBe('Bearer stale-token');
    expect(
      new Headers(fetchMock.mock.calls[1]?.[1]?.headers).has('Authorization'),
    ).toBe(false);
    expect(localStorage.getItem(AUTH_TOKEN_KEY)).toBeNull();
    expect(screen.queryByLabelText('Bearer token')).toBeNull();
  });

  it('shows external-authentication recovery when external credentials are missing', async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      new Response(
        JSON.stringify({
          error: 'unauthorized',
          auth_mode: 'external',
        }),
        {
          status: 401,
          headers: { 'Content-Type': 'application/json' },
        },
      ),
    );
    vi.stubGlobal('fetch', fetchMock);

    render(
      <AuthRequiredGate>
        <div>Protected content</div>
      </AuthRequiredGate>,
    );

    expect(
      await screen.findByRole('heading', {
        name: 'External authentication required',
      }),
    ).toBeDefined();
    expect(screen.getByRole('button', { name: 'Retry' })).toBeDefined();
    expect(screen.queryByLabelText('Bearer token')).toBeNull();
    expect(screen.queryByText('Protected content')).toBeNull();
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
});
