import type { UseMutationResult } from '@tanstack/react-query';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render as renderBare,
  screen,
  waitFor,
} from '@testing-library/react';
import type { ReactElement } from 'react';
import { Toaster, toast } from 'sonner';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { ApiError, type UpstreamDestinationRequest } from '../../lib/api';
import { AuthSessionProvider } from '../../lib/authSession';
import type { Upstream } from '../../lib/queries';
import * as queries from '../../lib/queries';
import {
  failedMutation,
  idleMutation,
  pendingMutation,
} from '../../lib/test-utils/hook-results';
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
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

vi.mock('../../lib/queries', async () => {
  const actual = (await vi.importActual('../../lib/queries')) as typeof queries;
  return {
    ...actual,
    useUpdateUpstreamDestination: vi.fn(),
  };
});

const upstream: Upstream = {
  id: 'upstream-api-key',
  name: 'API Key Primary',
  kind: 'anthropic_api_key',
  enabled: true,
  spec_revision: 7,
  base_url: 'https://proxy.example.com',
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
};

// The hook's result contract; the mock below must stay assignable to it.
type UpdateVariables = {
  id: string;
  body: UpstreamDestinationRequest;
  spec_revision: number;
};
type UpdateMutation = UseMutationResult<Upstream, Error, UpdateVariables>;

const mutate = vi.fn<UpdateMutation['mutate']>();
const mutateAsync = vi.fn<UpdateMutation['mutateAsync']>();
const fns = { mutate, mutateAsync };
let updateMutation: UpdateMutation = idleMutation(fns);

beforeEach(() => {
  vi.clearAllMocks();
  updateMutation = idleMutation(fns);
  mutateAsync.mockReturnValue(new Promise(() => {}));
  vi.mocked(queries.useUpdateUpstreamDestination).mockImplementation(
    () => updateMutation,
  );
});

afterEach(() => {
  cleanup();
  toast.dismiss();
});

const input = () =>
  screen.getByPlaceholderText('https://proxy.example.com') as HTMLInputElement;

describe('EndpointRow default', () => {
  test.each([
    ['unset', null],
    ['stored Anthropic URL', 'https://api.anthropic.com'],
  ])(
    'always shows the effective endpoint when %s, for both kinds',
    (_l, base) => {
      for (const kind of ['api_key', 'oauth'] as const) {
        const view = render(
          <EndpointRow
            upstream={{
              ...upstream,
              kind: kind === 'oauth' ? 'anthropic_oauth' : 'anthropic_api_key',
              base_url: base,
            }}
          />,
        );
        const row = screen.getByTestId('upstream-endpoint-row');
        expect(row.textContent).toContain('Endpoint');
        expect(row.textContent).toContain('Anthropicdefault');
        expect(
          screen.getByRole('button', { name: 'Change endpoint' }),
        ).toBeDefined();
        expect(
          screen.queryByRole('button', { name: 'Use a custom endpoint' }),
        ).toBeNull();
        view.unmount();
      }
    },
  );
  test.each([
    ['openai_api_key', 'https://api.openai.com/', 'OpenAI'],
    ['openai_oauth', 'https://chatgpt.com/backend-api/codex', 'OpenAI'],
    ['gemini_api_key', 'https://generativelanguage.googleapis.com/', 'Gemini'],
    [
      'gemini_oauth',
      'https://cloudcode-pa.googleapis.com/v1internal',
      'Gemini',
    ],
  ] as const)(
    'recognizes the runtime default for %s',
    (upstreamKind, baseUrl, label) => {
      render(
        <EndpointRow
          upstream={{ ...upstream, kind: upstreamKind, base_url: baseUrl }}
        />,
      );
      const row = screen.getByTestId('upstream-endpoint-row');
      expect(row.textContent).toContain(`${label}default`);
      expect(row.textContent).not.toContain(baseUrl);
    },
  );

  test.each([
    ['openai_oauth', 'https://api.openai.com/'],
    ['openai_oauth', 'https://chatgpt.com/backend-api/codex/'],
    ['openai_api_key', 'https://chatgpt.com/backend-api/codex'],
    ['gemini_oauth', 'https://cloudcode-pa.googleapis.com/'],
    ['gemini_oauth', 'https://cloudcode-pa.googleapis.com/v1internal/'],
    ['gemini_api_key', 'https://cloudcode-pa.googleapis.com/v1internal'],
  ] as const)(
    'keeps a near-miss provider URL custom for %s',
    (upstreamKind, baseUrl) => {
      render(
        <EndpointRow
          upstream={{ ...upstream, kind: upstreamKind, base_url: baseUrl }}
        />,
      );
      const row = screen.getByTestId('upstream-endpoint-row');
      expect(row.textContent).toContain(baseUrl);
      expect(row.textContent).not.toContain(
        upstreamKind.startsWith('openai') ? 'OpenAIdefault' : 'Geminidefault',
      );
    },
  );

  test.each([
    ['openai_oauth', 'https://chatgpt.com/backend-api/codex'],
    ['gemini_oauth', 'https://cloudcode-pa.googleapis.com/v1internal'],
  ] as const)(
    'saving the runtime default clears %s instead of storing it',
    (upstreamKind, baseUrl) => {
      render(<EndpointRow upstream={{ ...upstream, kind: upstreamKind }} />);
      fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
      fireEvent.change(input(), { target: { value: baseUrl } });
      fireEvent.click(screen.getByRole('button', { name: 'Save endpoint' }));

      expect(mutateAsync).toHaveBeenCalledTimes(1);
      expect(mutateAsync.mock.calls[0][0].body).toEqual({
        clear_base_url: true,
      });
    },
  );

  test.each([
    ['openai_api_key', 'OpenAI', 'https://api.openai.com'],
    ['openai_oauth', 'OpenAI', 'https://chatgpt.com/backend-api/codex'],
    ['gemini_api_key', 'Gemini', 'https://generativelanguage.googleapis.com'],
    [
      'gemini_oauth',
      'Gemini',
      'https://cloudcode-pa.googleapis.com/v1internal',
    ],
  ] as const)(
    'shows the native default endpoint for %s',
    (kind, provider, _endpoint) => {
      render(<EndpointRow upstream={{ ...upstream, kind, base_url: null }} />);
      const row = screen.getByTestId('upstream-endpoint-row');
      expect(row.textContent).toContain(`${provider}default`);
      expect(row.textContent).not.toContain('Anthropic');
    },
  );

  test('Change opens an empty, focused editor; Cancel refocuses Change', async () => {
    const agent = createSdkTestAgent();
    render(<EndpointRow upstream={{ ...upstream, base_url: null }} />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    expect(input().value).toBe('');
    expect(document.activeElement).toBe(input());
    expect(screen.queryByRole('button', { name: 'Use default' })).toBeNull();
    expect(
      screen
        .getByRole('button', { name: 'Save endpoint' })
        .hasAttribute('disabled'),
    ).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Change endpoint' }),
    );
    expect(mutateAsync).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.change(input(), {
      target: { value: 'https://other.example.com' },
    });
    expect(
      await agent.query({ kind: 'button', text: 'Save endpoint' }),
    ).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          label: 'Save endpoint',
          actions: expect.arrayContaining(['press']),
        }),
      ]),
    );
    await agent.act([{ ref: 'Cancel', action: 'press' }]);
    expect(screen.queryByRole('textbox', { name: 'Base URL' })).toBeNull();
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Change endpoint' }),
    );
    expect(mutateAsync).not.toHaveBeenCalled();
  });
});

describe('EndpointRow custom', () => {
  test.each([
    ['upstreams:update', false],
    ['upstream_credentials:update', true],
  ] as const)(
    'offers Change in enforce mode with %s: %s',
    (permission, allowed) => {
      render(
        <AuthSessionProvider
          session={{
            authority: 'issuer',
            subject: 'operator',
            kind: 'human',
            provider_id: 'access',
            auth_mode: 'external',
            mode: 'enforce',
            permissions: ['upstreams:read', permission],
            email: null,
            display_name: null,
            expires_at_unix_secs: null,
            catalog_epoch: 1,
            actor_id: 'operator-id',
            actor_etag: 2,
            settings_etag: 3,
          }}
          refreshSession={async () => {}}
        >
          <EndpointRow upstream={upstream} />
        </AuthSessionProvider>,
      );
      expect(screen.getByText(upstream.base_url!)).toBeDefined();
      expect(
        screen.queryByRole('button', { name: 'Change endpoint' }) !== null,
      ).toBe(allowed);
    },
  );

  test.each([
    'https://api.anthropic.com/v1/',
    'https://api.anthropic.com/?x=1',
    'https://api.anthropic.com:8443',
  ])('a stored Anthropic near-miss %s stays custom', (base) => {
    render(<EndpointRow upstream={{ ...upstream, base_url: base }} />);
    const row = screen.getByTestId('upstream-endpoint-row');
    expect(row.textContent).toContain(base);
    expect(row.textContent).not.toContain('Anthropicdefault');
  });

  test('saving an Anthropic near-miss stores it instead of clearing', () => {
    render(<EndpointRow upstream={upstream} />);
    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.change(input(), {
      target: { value: 'https://api.anthropic.com/v1/' },
    });
    fireEvent.keyDown(input(), { key: 'Enter' });
    expect(mutateAsync).toHaveBeenCalledTimes(1);
    expect(mutateAsync.mock.calls[0][0].body).toEqual({
      base_url: 'https://api.anthropic.com/v1/',
    });
  });

  test('locks actions, shows saving progress, and submits only once', () => {
    const view = render(<EndpointRow upstream={upstream} />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.change(input(), {
      target: { value: ' https://other.example.com ' },
    });
    fireEvent.keyDown(input(), { key: 'Enter' });

    expect(mutateAsync).toHaveBeenCalledTimes(1);
    expect(mutateAsync).toHaveBeenCalledWith({
      id: upstream.id,
      body: { base_url: 'https://other.example.com' },
      spec_revision: upstream.spec_revision,
    });

    updateMutation = pendingMutation(mutateAsync.mock.calls[0][0], fns);
    view.rerender(<EndpointRow upstream={upstream} />);

    const saving = screen.getByRole('button', { name: 'Save endpoint' });
    expect(saving.getAttribute('aria-disabled')).toBe('true');
    expect(
      screen.getByRole('button', { name: 'Cancel' }).hasAttribute('disabled'),
    ).toBe(true);

    fireEvent.click(saving);
    expect(mutateAsync).toHaveBeenCalledTimes(1);
  });

  test('two submits at once save once', () => {
    render(<EndpointRow upstream={upstream} />);
    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.change(input(), { target: { value: 'https://other.example' } });
    fireEvent.keyDown(input(), { key: 'Enter' });
    fireEvent.keyDown(input(), { key: 'Enter' });
    expect(mutateAsync).toHaveBeenCalledTimes(1);
  });

  test('Save stays disabled while the value is unchanged or empty', () => {
    render(<EndpointRow upstream={upstream} />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    expect(input().value).toBe('https://proxy.example.com');
    expect(
      screen
        .getByRole('button', { name: 'Save endpoint' })
        .hasAttribute('disabled'),
    ).toBe(true);
    fireEvent.change(input(), { target: { value: '  ' } });
    expect(
      screen
        .getByRole('button', { name: 'Save endpoint' })
        .hasAttribute('disabled'),
    ).toBe(true);
    expect(mutateAsync).not.toHaveBeenCalled();
  });

  test('saving the Anthropic URL clears instead of storing it as custom', () => {
    render(<EndpointRow upstream={upstream} />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.change(input(), {
      target: { value: 'https://api.anthropic.com' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save endpoint' }));

    expect(mutateAsync).toHaveBeenCalledTimes(1);
    expect(mutateAsync.mock.calls[0][0].body).toEqual({ clear_base_url: true });
  });

  test('does not change the URL when props refetch under an untouched edit', () => {
    const view = render(<EndpointRow upstream={upstream} />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    view.rerender(
      <EndpointRow
        upstream={{
          ...upstream,
          base_url: 'https://refetched.example.com',
          spec_revision: 8,
        }}
      />,
    );

    expect(
      screen
        .getByRole('button', { name: 'Save endpoint' })
        .hasAttribute('disabled'),
    ).toBe(true);
    expect(mutateAsync).not.toHaveBeenCalled();
  });

  test('a refresh under an open editor keeps the opening revision: no silent overwrite', () => {
    const toastError = vi.spyOn(toast, 'error');
    const a = { ...upstream, spec_revision: 1 };
    const view = render(<EndpointRow upstream={a} />);
    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    // Another admin saved B; the upstream poll refreshes the row's props.
    const b = {
      ...upstream,
      base_url: 'https://b.example.com',
      spec_revision: 2,
    };
    view.rerender(<EndpointRow upstream={b} />);
    fireEvent.change(input(), {
      target: { value: 'https://mine.example.com' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save endpoint' }));

    const sent = {
      id: upstream.id,
      body: { base_url: 'https://mine.example.com' },
      spec_revision: 1,
    };
    expect(mutateAsync).toHaveBeenCalledTimes(1);
    expect(mutateAsync).toHaveBeenCalledWith(sent);

    // The server refuses the older revision; the draft stays with the reason.
    updateMutation = failedMutation(
      new ApiError(409, 'stale_revision', null, 'stale revision'),
      sent,
      fns,
    );
    view.rerender(<EndpointRow upstream={b} />);
    expect(screen.getByRole('alert').textContent).toBe(
      'This upstream changed since you opened the editor. Cancel → open it again.',
    );
    expect(input().value).toBe('https://mine.example.com');
    expect(toastError).not.toHaveBeenCalled();
  });

  test('a save failure renders inline', () => {
    updateMutation = failedMutation<Upstream, UpdateVariables>(
      new Error('Request failed (409)'),
      { id: upstream.id, body: { base_url: 'x' }, spec_revision: 7 },
      fns,
    );
    render(<EndpointRow upstream={upstream} editing />);
    expect(screen.getByRole('alert').textContent).toBe('Request failed (409)');
  });

  test('"Use default" clears and offers Undo; a failed Undo reports', async () => {
    const error = vi.spyOn(toast, 'error');
    mutateAsync.mockResolvedValueOnce({
      ...upstream,
      base_url: null,
      spec_revision: 8,
    });
    mutateAsync.mockRejectedValueOnce(new Error('conflict'));
    render(
      <>
        <EndpointRow upstream={upstream} />
        <Toaster />
      </>,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.click(screen.getByRole('button', { name: 'Use default' }));

    expect(mutateAsync).toHaveBeenCalledTimes(1);
    expect(mutateAsync.mock.calls[0][0].body).toEqual({ clear_base_url: true });
    fireEvent.click(
      await screen.findByRole('button', {
        name: 'Undo: Endpoint for API Key Primary set to the default',
      }),
    );
    await waitFor(() => expect(mutateAsync).toHaveBeenCalled());
    expect(mutateAsync).toHaveBeenCalledWith({
      id: upstream.id,
      body: { base_url: 'https://proxy.example.com' },
      spec_revision: 8,
    });
    await waitFor(() =>
      expect(error).toHaveBeenCalledWith(
        'Endpoint for API Key Primary was not changed back',
        {
          description: undefined,
        },
      ),
    );
  });
});

describe('UI-AC-02 / UI-O-02 endpoint edit to custom', () => {
  test('Save PUTs with the revision, returns focus to Change, and offers Undo', async () => {
    mutateAsync.mockResolvedValueOnce({
      ...upstream,
      base_url: 'http://127.0.0.1:9080',
    });
    mutateAsync.mockResolvedValueOnce(upstream);
    render(
      <>
        <EndpointRow upstream={{ ...upstream, base_url: null }} />
        <Toaster />
      </>,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    const field = screen.getByLabelText('Base URL') as HTMLInputElement;
    expect(field.value).toBe('');
    expect(field.getAttribute('placeholder')).toBe('https://proxy.example.com');
    expect(document.activeElement).toBe(field);
    fireEvent.change(field, { target: { value: 'http://127.0.0.1:9080' } });
    fireEvent.keyDown(field, { key: 'Enter' });

    expect(mutateAsync).toHaveBeenCalledWith({
      id: upstream.id,
      body: { base_url: 'http://127.0.0.1:9080' },
      spec_revision: upstream.spec_revision,
    });
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole('button', { name: 'Change endpoint' }),
      ),
    );
    fireEvent.click(
      await screen.findByRole('button', {
        name: 'Undo: Endpoint for API Key Primary set to http://127.0.0.1:9080',
      }),
    );
    await waitFor(() => expect(mutateAsync).toHaveBeenCalled());
    expect(mutateAsync).toHaveBeenCalledWith(
      expect.objectContaining({ body: { clear_base_url: true } }),
    );
  });
});
