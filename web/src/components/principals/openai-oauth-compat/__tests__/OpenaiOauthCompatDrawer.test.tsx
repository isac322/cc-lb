import {
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../../../lib/api';
import * as queries from '../../../../lib/queries';
import {
  pendingQuery,
  successQuery,
} from '../../../../lib/test-utils/hook-results';
import { renderRouted } from '../../../../lib/test-utils/routed';
import { SERVER_DEFAULTS } from '../fields';
import { OpenaiOauthCompatDrawer } from '../OpenaiOauthCompatDrawer';

const principalOf = (
  openai_oauth_compat: queries.Principal['openai_oauth_compat'] = {
    sampling: 'reject',
  },
  revision = 7,
): queries.Principal => ({
  id: 'principal-1',
  name: 'Codex principal',
  kind: 'machine',
  enabled: true,
  revision,
  allowed_models: [],
  allowed_upstreams: [],
  default_limits: [],
  openai_oauth_compat,
});

const mutate = vi.fn();
const mockPolicy = (policy: object | undefined, query: object = {}) =>
  vi.mocked(queries.useConfigEditor).mockReturnValue({
    ...successQuery(
      policy && { effective_config: { openai_oauth_compat: policy } },
    ),
    ...query,
  } as never);

function renderDrawer(principal = principalOf(), onOpenChange = vi.fn()) {
  renderRouted(
    <OpenaiOauthCompatDrawer
      principal={principal}
      open
      onOpenChange={onOpenChange}
    />,
  );
  return { onOpenChange };
}

const search = (text: string) =>
  fireEvent.change(screen.getByLabelText('Search compatibility settings'), {
    target: { value: text },
  });
const row = (key: string) =>
  screen.getByTestId(`openai-oauth-compat-row-${key}`);
const saveButton = () => screen.getByRole('button', { name: 'Save changes' });

/** Finds a setting, opens it and picks an answer. */
function choose(label: string, answer: string | RegExp) {
  search(label);
  fireEvent.click(screen.getByRole('button', { name: `Edit ${label}` }));
  fireEvent.click(
    within(screen.getByRole('radiogroup', { name: label })).getByRole('radio', {
      name: answer,
    }),
  );
}
const saved = () => mutate.mock.lastCall?.[0];

beforeEach(() => {
  mutate.mockReset();
  vi.spyOn(queries, 'useUpdatePrincipalOpenaiOauthCompat').mockReturnValue({
    mutate,
    isPending: false,
  } as never);
  vi.spyOn(queries, 'usePrincipalWritePending').mockReturnValue(0);
  vi.spyOn(queries, 'usePrincipals').mockReturnValue(pendingQuery() as never);
  vi.spyOn(queries, 'useConfigEditor');
  mockPolicy(SERVER_DEFAULTS);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('OpenaiOauthCompatDrawer', () => {
  it('leads with the overrides and what the server would do instead', () => {
    renderDrawer();
    expect(screen.getByText('Codex principal: 1 override')).toBeDefined();
    expect(row('sampling').textContent).toContain('Reject the request');
    expect(row('sampling').textContent).toContain(
      'server default: Ignore the option',
    );
    search('store requests');
    expect(row('store_true').textContent).toContain(
      'Change to a supported value',
    );
    expect(row('store_true').textContent).not.toContain('server default');
  });

  it('shows the policy the server reports, not the built-in one', () => {
    mockPolicy({ ...SERVER_DEFAULTS, prompt_cache_breakpoint: 'passthrough' });
    renderDrawer();
    search('prompt cache breakpoints');
    expect(row('prompt_cache_breakpoint').textContent).toContain(
      'Forward unchanged',
    );
  });

  it('finds settings by other words and says when there are none', () => {
    renderDrawer();
    search('temperature');
    expect(row('sampling')).toBeDefined();
    search('file search');
    expect(row('hosted_tools')).toBeDefined();
    search('zzz');
    expect(screen.getByRole('status').textContent).toContain('zzz');
    fireEvent.click(screen.getByRole('button', { name: 'Clear search' }));
    expect(row('sampling')).toBeDefined();
  });

  it('is read-only and guesses nothing while the server policy is unknown', () => {
    const refetch = vi.fn();
    mockPolicy(undefined, { isError: true, refetch });
    renderDrawer();
    search('store requests');
    expect(row('store_true').textContent).toContain('unknown');
    expect(row('store_true').textContent).not.toContain(
      'Change to a supported value',
    );
    expect(screen.queryByRole('button', { name: /^Edit / })).toBeNull();
    expect(saveButton().hasAttribute('disabled')).toBe(true);
    expect(
      screen
        .getByRole('button', { name: 'Reset to defaults' })
        .hasAttribute('disabled'),
    ).toBe(true);
    fireEvent.click(
      within(
        screen.getByTestId('openai-oauth-compat-policy-unavailable'),
      ).getByRole('button', { name: 'Retry' }),
    );
    expect(refetch).toHaveBeenCalledOnce();
  });

  it('asks about the 30 days of audio before turning transcription on', async () => {
    renderDrawer();
    choose('Audio transcription', 'On');
    const question = () => screen.findByRole('alertdialog');
    expect((await question()).textContent).toContain('30 days');
    fireEvent.click(
      within(await question()).getByRole('button', { name: 'Cancel' }),
    );
    expect(saveButton().hasAttribute('disabled')).toBe(true);

    fireEvent.click(screen.getByRole('radio', { name: 'On' }));
    fireEvent.click(
      within(await question()).getByRole('button', {
        name: 'Turn on transcription',
      }),
    );
    fireEvent.click(saveButton());
    expect(saved().openai_oauth_compat).toEqual({
      sampling: 'reject',
      transcription: 'enabled',
    });
  });

  it('keeps warning about the audio when the server default turns it on', () => {
    mockPolicy({ ...SERVER_DEFAULTS, transcription: 'enabled' });
    renderDrawer();
    search('audio transcription');
    expect(row('transcription').textContent).toContain('30 days');
  });

  it('saves changed overrides with the kept ones and drops inherited keys', () => {
    renderDrawer(
      principalOf({ sampling: 'reject', prompt_cache_options: 'reject' }),
    );
    expect(saveButton().hasAttribute('disabled')).toBe(true);
    choose('Prompt cache breakpoints', 'Forward unchanged');
    choose('System message type', 'Reject the request');
    choose('Implicit prompt cache options', /^Use the server default/);
    expect(row('prompt_cache_options').textContent).toContain(
      'Ignore the option',
    );
    fireEvent.click(saveButton());
    expect(mutate).toHaveBeenCalledExactlyOnceWith(
      {
        id: 'principal-1',
        expected_revision: 7,
        openai_oauth_compat: {
          sampling: 'reject',
          prompt_cache_breakpoint: 'passthrough',
          system_message_type: 'reject',
        },
      },
      expect.any(Object),
    );
  });

  it('clears every override only when the reset is saved', () => {
    renderDrawer();
    fireEvent.click(screen.getByRole('button', { name: 'Reset to defaults' }));
    expect(mutate).not.toHaveBeenCalled();
    fireEvent.click(saveButton());
    expect(saved()).toEqual({
      id: 'principal-1',
      expected_revision: 7,
      openai_oauth_compat: null,
    });
  });

  it('puts my overrides on top of the latest ones after a conflict', async () => {
    const latest = principalOf({ sampling: 'reject', background: 'reject' }, 8);
    vi.mocked(queries.usePrincipals).mockReturnValue(
      successQuery(
        { principals: [latest] },
        {
          refetch: vi
            .fn()
            .mockResolvedValue({ data: { principals: [latest] } }),
        },
      ) as never,
    );
    mutate.mockImplementationOnce((_vars, options) =>
      options.onError(new ApiError(412, 'stale_revision', null, 'stale')),
    );
    renderDrawer();
    choose('Store requests marked true', 'Reject the request');
    fireEvent.click(saveButton());
    expect(saveButton().hasAttribute('disabled')).toBe(true);
    const keep = screen.getByRole('button', {
      name: 'Load latest and keep my changes',
    });
    await waitFor(() => expect(keep.hasAttribute('disabled')).toBe(false));
    fireEvent.click(keep);
    fireEvent.click(saveButton());
    expect(saved()).toEqual({
      id: 'principal-1',
      expected_revision: 8,
      openai_oauth_compat: {
        sampling: 'reject',
        background: 'reject',
        store_true: 'reject',
      },
    });
  });

  it('shows a refusal next to the kept draft', () => {
    mutate.mockImplementationOnce((_vars, options) =>
      options.onError(new Error('database is busy')),
    );
    const { onOpenChange } = renderDrawer();
    choose('Store requests marked true', 'Reject the request');
    fireEvent.click(saveButton());
    expect(screen.getByText('database is busy')).toBeDefined();
    expect(row('store_true').textContent).toContain('Reject the request');
    expect(onOpenChange).not.toHaveBeenCalled();
    expect(saveButton().hasAttribute('disabled')).toBe(false);
  });

  it('locks editing during another write to the principal', () => {
    vi.mocked(queries.usePrincipalWritePending).mockReturnValue(1);
    renderDrawer();
    expect(screen.queryByRole('button', { name: /^Edit / })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Reset to defaults' }));
    expect(screen.getByText('Codex principal: 1 override')).toBeDefined();
  });
});
