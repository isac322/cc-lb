import type { UseMutationResult } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { toast } from 'sonner';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { ApiError, type UpstreamDestinationRequest } from '../../lib/api';
import { AuthSessionProvider } from '../../lib/authSession';
import type { Upstream } from '../../lib/queries';
import * as queries from '../../lib/queries';
import {
  failedMutation,
  idleMutation,
  mutationContext,
  pendingMutation,
} from '../../lib/test-utils/hook-results';
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
import { EndpointRow } from './EndpointRow';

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

/** A `mutate` that settles with `updated` as the server's answer. */
const succeedWith =
  (updated: Upstream): UpdateMutation['mutate'] =>
  (vars, options) =>
    options?.onSuccess?.(updated, vars, undefined, mutationContext);

beforeEach(() => {
  vi.clearAllMocks();
  updateMutation = idleMutation(fns);
  vi.mocked(queries.useUpdateUpstreamDestination).mockImplementation(
    () => updateMutation,
  );
});

afterEach(cleanup);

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
            kind={kind}
          />,
        );
        const row = screen.getByTestId('upstream-endpoint-row');
        expect(row.textContent).toContain('Endpoint');
        expect(row.textContent).toContain('Anthropic (default)');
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
    ['openai_api_key', 'https://api.openai.com/', 'OpenAI', 'api_key'],
    [
      'openai_oauth',
      'https://chatgpt.com/backend-api/codex',
      'OpenAI',
      'oauth',
    ],
    [
      'gemini_api_key',
      'https://generativelanguage.googleapis.com/',
      'Gemini',
      'api_key',
    ],
    [
      'gemini_oauth',
      'https://cloudcode-pa.googleapis.com/v1internal',
      'Gemini',
      'oauth',
    ],
  ] as const)(
    'recognizes the runtime default for %s',
    (upstreamKind, baseUrl, label, kind) => {
      render(
        <EndpointRow
          upstream={{ ...upstream, kind: upstreamKind, base_url: baseUrl }}
          kind={kind}
        />,
      );
      const row = screen.getByTestId('upstream-endpoint-row');
      expect(row.textContent).toContain(`${label} (default)`);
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
          kind={upstreamKind.endsWith('_oauth') ? 'oauth' : 'api_key'}
        />,
      );
      const row = screen.getByTestId('upstream-endpoint-row');
      expect(row.textContent).toContain(baseUrl);
      expect(row.textContent).not.toContain(
        upstreamKind.startsWith('openai')
          ? 'OpenAI (default)'
          : 'Gemini (default)',
      );
    },
  );

  test.each([
    ['openai_oauth', 'https://chatgpt.com/backend-api/codex'],
    ['gemini_oauth', 'https://cloudcode-pa.googleapis.com/v1internal'],
  ] as const)(
    'saving the runtime default clears %s instead of storing it',
    (upstreamKind, baseUrl) => {
      render(
        <EndpointRow
          upstream={{ ...upstream, kind: upstreamKind }}
          kind="oauth"
        />,
      );
      fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
      fireEvent.change(input(), { target: { value: baseUrl } });
      fireEvent.click(screen.getByRole('button', { name: 'Save' }));

      expect(mutate).toHaveBeenCalledTimes(1);
      expect(mutate.mock.calls[0][0].body).toEqual({ clear_base_url: true });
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
      render(
        <EndpointRow
          upstream={{ ...upstream, kind, base_url: null }}
          kind={kind.endsWith('_oauth') ? 'oauth' : 'api_key'}
        />,
      );
      const row = screen.getByTestId('upstream-endpoint-row');
      expect(row.textContent).toContain(`${provider} (default)`);
      expect(row.textContent).not.toContain('Anthropic');
    },
  );

  test('Change opens an empty, focused editor; Cancel refocuses Change', async () => {
    const agent = createSdkTestAgent();
    render(
      <EndpointRow upstream={{ ...upstream, base_url: null }} kind="oauth" />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    expect(input().value).toBe('');
    expect(document.activeElement).toBe(input());
    expect(
      screen.getByText('Requests go here instead of Anthropic.'),
    ).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Use default' })).toBeNull();
    expect(
      screen.getByRole('button', { name: 'Save' }).hasAttribute('disabled'),
    ).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Change endpoint' }),
    );
    expect(mutate).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.change(input(), {
      target: { value: 'https://other.example.com' },
    });
    expect(await agent.query({ kind: 'button', text: 'Save' })).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          label: 'Save',
          actions: expect.arrayContaining(['press']),
        }),
      ]),
    );
    await agent.act([{ ref: 'Cancel', action: 'press' }]);
    expect(screen.queryByRole('textbox', { name: 'Base URL' })).toBeNull();
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Change endpoint' }),
    );
    expect(mutate).not.toHaveBeenCalled();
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
          <EndpointRow upstream={upstream} kind="api_key" />
        </AuthSessionProvider>,
      );
      expect(screen.getByText(upstream.base_url!)).toBeDefined();
      expect(
        screen.queryByRole('button', { name: 'Change endpoint' }) !== null,
      ).toBe(allowed);
    },
  );

  test('shows the URL in mono with the kind hint', () => {
    render(<EndpointRow upstream={upstream} kind="api_key" />);
    expect(screen.getByText('https://proxy.example.com').className).toContain(
      'font-mono',
    );
    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    expect(
      screen.getByText('Requests and key checks go here instead of Anthropic.'),
    ).toBeDefined();
  });

  test.each([
    'https://api.anthropic.com/v1/',
    'https://api.anthropic.com/?x=1',
    'https://api.anthropic.com:8443',
  ])('a stored Anthropic near-miss %s stays custom', (base) => {
    render(
      <EndpointRow upstream={{ ...upstream, base_url: base }} kind="api_key" />,
    );
    const row = screen.getByTestId('upstream-endpoint-row');
    expect(row.textContent).toContain(base);
    expect(row.textContent).not.toContain('Anthropic (default)');
  });

  test('saving an Anthropic near-miss stores it instead of clearing', () => {
    render(<EndpointRow upstream={upstream} kind="api_key" />);
    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.change(input(), {
      target: { value: 'https://api.anthropic.com/v1/' },
    });
    fireEvent.keyDown(input(), { key: 'Enter' });
    expect(mutate).toHaveBeenCalledTimes(1);
    expect(mutate.mock.calls[0][0].body).toEqual({
      base_url: 'https://api.anthropic.com/v1/',
    });
  });

  test('locks actions, shows saving progress, and submits only once', () => {
    const view = render(<EndpointRow upstream={upstream} kind="api_key" />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    expect(
      screen.getByTestId('upstream-endpoint-row').getAttribute('aria-busy'),
    ).toBe('false');
    fireEvent.change(input(), {
      target: { value: ' https://other.example.com ' },
    });
    fireEvent.keyDown(input(), { key: 'Enter' });

    expect(mutate).toHaveBeenCalledTimes(1);
    expect(mutate).toHaveBeenCalledWith(
      {
        id: upstream.id,
        body: { base_url: 'https://other.example.com' },
        spec_revision: upstream.spec_revision,
      },
      expect.anything(),
    );

    updateMutation = pendingMutation(mutate.mock.calls[0][0], fns);
    view.rerender(<EndpointRow upstream={upstream} kind="api_key" />);

    expect(
      screen.getByTestId('upstream-endpoint-row').getAttribute('aria-busy'),
    ).toBe('true');
    const saving = screen.getByRole('button', { name: 'Saving…' });
    expect(saving.hasAttribute('disabled')).toBe(true);
    expect(
      screen.getByRole('button', { name: 'Cancel' }).hasAttribute('disabled'),
    ).toBe(true);

    fireEvent.click(saving);
    expect(mutate).toHaveBeenCalledTimes(1);
  });

  test('Save stays disabled while the value is unchanged or empty', () => {
    render(<EndpointRow upstream={upstream} kind="api_key" />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    expect(input().value).toBe('https://proxy.example.com');
    expect(
      screen.getByRole('button', { name: 'Save' }).hasAttribute('disabled'),
    ).toBe(true);
    fireEvent.change(input(), { target: { value: '  ' } });
    expect(
      screen.getByRole('button', { name: 'Save' }).hasAttribute('disabled'),
    ).toBe(true);
    expect(mutate).not.toHaveBeenCalled();
  });

  test('saving the Anthropic URL clears instead of storing it as custom', () => {
    render(<EndpointRow upstream={upstream} kind="api_key" />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.change(input(), {
      target: { value: 'https://api.anthropic.com' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save' }));

    expect(mutate).toHaveBeenCalledTimes(1);
    expect(mutate.mock.calls[0][0].body).toEqual({ clear_base_url: true });
  });

  test('does not change the URL when props refetch under an untouched edit', () => {
    const view = render(<EndpointRow upstream={upstream} kind="api_key" />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    view.rerender(
      <EndpointRow
        upstream={{
          ...upstream,
          base_url: 'https://refetched.example.com',
          spec_revision: 8,
        }}
        kind="api_key"
      />,
    );

    expect(
      screen.getByRole('button', { name: 'Save' }).hasAttribute('disabled'),
    ).toBe(true);
    expect(mutate).not.toHaveBeenCalled();
  });

  test('a refresh under an open editor keeps the opening revision: no silent overwrite', () => {
    const toastError = vi.spyOn(toast, 'error');
    const a = { ...upstream, spec_revision: 1 };
    const view = render(<EndpointRow upstream={a} kind="api_key" />);
    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    // Another admin saved B; the upstream poll refreshes the row's props.
    const b = {
      ...upstream,
      base_url: 'https://b.example.com',
      spec_revision: 2,
    };
    view.rerender(<EndpointRow upstream={b} kind="api_key" />);
    fireEvent.change(input(), {
      target: { value: 'https://mine.example.com' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save' }));

    const sent = {
      id: upstream.id,
      body: { base_url: 'https://mine.example.com' },
      spec_revision: 1,
    };
    expect(mutate).toHaveBeenCalledTimes(1);
    expect(mutate).toHaveBeenCalledWith(sent, expect.anything());

    // The server refuses the older revision; the draft stays with the reason.
    updateMutation = failedMutation(
      new ApiError(409, 'stale_revision', null, 'stale revision'),
      sent,
      fns,
    );
    view.rerender(<EndpointRow upstream={b} kind="api_key" />);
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
    render(<EndpointRow upstream={upstream} kind="api_key" editing />);
    expect(screen.getByRole('alert').textContent).toBe('Request failed (409)');
  });

  test('"Use default" clears and offers Undo; a failed Undo reports', async () => {
    const success = vi.spyOn(toast, 'success');
    const error = vi.spyOn(toast, 'error');
    mutate.mockImplementationOnce(
      succeedWith({ ...upstream, base_url: null, spec_revision: 8 }),
    );
    mutateAsync.mockRejectedValueOnce(new Error('conflict'));
    render(<EndpointRow upstream={upstream} kind="api_key" />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    fireEvent.click(screen.getByRole('button', { name: 'Use default' }));

    expect(mutate).toHaveBeenCalledTimes(1);
    expect(mutate.mock.calls[0][0].body).toEqual({ clear_base_url: true });
    expect(success).toHaveBeenCalledWith(
      'Using the default endpoint',
      expect.objectContaining({
        action: expect.objectContaining({ label: 'Undo' }),
      }),
    );

    const action = success.mock.calls[0]?.[1]?.action;
    if (!(typeof action === 'object' && action && 'onClick' in action)) {
      throw new Error('undo toast has no action button');
    }
    action.onClick({} as Parameters<typeof action.onClick>[0]);
    expect(mutateAsync).toHaveBeenCalledWith({
      id: upstream.id,
      body: { base_url: 'https://proxy.example.com' },
      spec_revision: 8,
    });
    await waitFor(() =>
      expect(error).toHaveBeenCalledWith('Undo failed: conflict'),
    );
  });

  test('offers no inline key fields: the key is replaced from Access', () => {
    render(<EndpointRow upstream={upstream} kind="api_key" />);

    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    expect(
      screen.queryByPlaceholderText(
        'Enter new API key to replace stored value',
      ),
    ).toBeNull();
    expect(screen.queryByText('Literal value')).toBeNull();
  });
});

describe('UI-AC-02 / UI-O-02 endpoint edit to custom', () => {
  test.each(['api_key', 'oauth'] as const)(
    '%s: Save PUTs with the revision, toasts, and returns focus to Change',
    (kind) => {
      const success = vi.spyOn(toast, 'success');
      mutate.mockImplementationOnce(
        succeedWith({ ...upstream, base_url: 'http://127.0.0.1:9080' }),
      );
      render(
        <EndpointRow upstream={{ ...upstream, base_url: null }} kind={kind} />,
      );

      fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
      const field = screen.getByLabelText('Base URL') as HTMLInputElement;
      expect(field.value).toBe('');
      expect(field.getAttribute('placeholder')).toBe(
        'https://proxy.example.com',
      );
      expect(document.activeElement).toBe(field);
      fireEvent.change(field, { target: { value: 'http://127.0.0.1:9080' } });
      fireEvent.keyDown(field, { key: 'Enter' });

      expect(mutate).toHaveBeenCalledWith(
        {
          id: upstream.id,
          body: { base_url: 'http://127.0.0.1:9080' },
          spec_revision: upstream.spec_revision,
        },
        expect.anything(),
      );
      expect(success).toHaveBeenCalledWith('Custom endpoint saved');
      expect(document.activeElement).toBe(
        screen.getByRole('button', { name: 'Change endpoint' }),
      );
    },
  );

  test('OAuth custom URL reads with the OAuth hint and offers Use default', () => {
    render(<EndpointRow upstream={upstream} kind="oauth" />);
    fireEvent.click(screen.getByRole('button', { name: 'Change endpoint' }));
    expect(
      screen.getByText('Requests go here instead of Anthropic.'),
    ).toBeDefined();
    expect(screen.getByRole('button', { name: 'Use default' })).toBeDefined();
  });
});
