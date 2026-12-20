import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as queries from '../../../../lib/queries';
import { createSdkTestAgent } from '../../../../lib/test-utils/ui-sdk';
import { OpenaiOauthCompatCard } from '../OpenaiOauthCompatCard';

const mockPrincipal: queries.Principal = {
  id: 'principal-1',
  name: 'Codex principal',
  kind: 'machine',
  enabled: true,
  revision: 7,
  allowed_models: [],
  allowed_upstreams: [],
  default_limits: [],
  openai_oauth_compat: { sampling: 'reject' },
};

const effectivePolicy = {
  store_true: 'coerce',
  sampling: 'drop',
  logprobs: 'drop',
  truncation_auto: 'emulate',
  prompt_cache_in_memory: 'drop',
  prompt_cache_breakpoint: 'drop',
  prompt_cache_options: 'drop',
  system_message_type: 'drop',
  service_tier: 'coerce',
  web_search_preview: 'coerce',
  metadata: 'drop_echo',
  max_tool_calls: 'drop',
  background: 'drop',
  hosted_tools: 'drop_tool',
  compact: 'emulate',
  chat_n: 'emulate',
  chat_stop: 'emulate',
  chat_seed_penalties: 'drop',
  transcription: 'disabled',
};

function renderCard(principal = mockPrincipal) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={queryClient}>
      <OpenaiOauthCompatCard principal={principal} />
    </QueryClientProvider>,
  );
}

describe('OpenaiOauthCompatCard', () => {
  const mutate = vi.fn();

  beforeEach(() => {
    mutate.mockReset();
    vi.spyOn(queries, 'useUpdatePrincipalOpenaiOauthCompat').mockReturnValue({
      mutate,
      isPending: false,
    } as never);
    vi.spyOn(queries, 'usePrincipalWritePending').mockReturnValue(0);
    vi.spyOn(queries, 'useConfigEditor').mockReturnValue({
      data: { effective_config: { openai_oauth_compat: effectivePolicy } },
      isLoading: false,
    } as never);
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('renders overridden versus inherited state without duplicate effective copy', () => {
    renderCard();
    expect(screen.getByText('Public OpenAI API compatibility')).toBeDefined();

    expect(
      screen.getByTestId('openai-oauth-compat-row-sampling').textContent,
    ).toContain('Override');
    expect(
      screen.getByTestId('openai-oauth-compat-row-sampling').textContent,
    ).toContain('Reject the request');
    expect(
      screen.getByTestId('openai-oauth-compat-row-store_true').textContent,
    ).toContain('Inherit (server: Coerce to a supported value)');
    expect(
      screen.getByTestId('openai-oauth-compat-row-store_true').textContent,
    ).not.toContain('Override');
    expect(screen.getByLabelText('Sampling controls details')).toBeDefined();
  });

  it('stays read-only and claims no server value when the policy is unavailable', async () => {
    const sdk = createSdkTestAgent();
    vi.spyOn(queries, 'useConfigEditor').mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
    } as never);
    renderCard();

    expect(
      screen.getByTestId('openai-oauth-compat-policy-unavailable').textContent,
    ).toContain('could not be loaded');
    const storeRow = screen.getByTestId('openai-oauth-compat-row-store_true');
    expect(storeRow.textContent).toContain(
      'Inherit (server value unavailable)',
    );
    expect(storeRow.textContent).not.toContain('Coerce to a supported value');
    expect(
      screen
        .getByRole('button', { name: 'Save changes' })
        .hasAttribute('disabled'),
    ).toBe(true);
    expect(
      screen
        .getByRole('button', { name: 'Reset to defaults' })
        .hasAttribute('disabled'),
    ).toBe(true);
    const [store] = await sdk.query({
      kind: 'select',
      text: 'Store requests marked true',
    });
    expect(store).toMatchObject({ disabled: true, actions: [] });
    await expect(
      sdk.act([{ ref: store!.ref, action: 'setValue', args: ['reject'] }]),
    ).rejects.toThrow(/disabled|takes no setValue/i);
    expect(mutate).not.toHaveBeenCalled();
  });

  it('confirms the 30-day retention before enabling transcription', async () => {
    const sdk = createSdkTestAgent();
    renderCard();
    const user = userEvent.setup();
    await user.click(
      screen.getByRole('combobox', { name: 'Audio transcription' }),
    );

    await user.click(
      await within(screen.getByTestId('select-popup')).findByRole('option', {
        name: 'Enabled',
      }),
    );

    expect(
      await screen.findByText('Enable audio transcription?'),
    ).toBeDefined();
    const [review] = await sdk.query({
      kind: 'dialog',
      text: 'Enable audio transcription?',
    });
    expect(review).toMatchObject({ open: true });
    await sdk.act([{ ref: review!.ref, action: 'press', args: ['Cancel'] }]);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(mutate).not.toHaveBeenCalled();

    await user.click(
      screen.getByRole('combobox', { name: 'Audio transcription' }),
    );
    await user.click(
      await within(screen.getByTestId('select-popup')).findByRole('option', {
        name: 'Enabled',
      }),
    );
    await user.click(
      screen.getByRole('button', { name: 'Enable transcription' }),
    );
    await user.click(screen.getByRole('button', { name: 'Save changes' }));

    expect(mutate).toHaveBeenCalledWith(
      expect.objectContaining({
        openai_oauth_compat: {
          sampling: 'reject',
          transcription: 'enabled',
        },
      }),
      expect.any(Object),
    );
  });

  it('saves only the changed override keys merged with existing overrides', async () => {
    const sdk = createSdkTestAgent();
    renderCard();
    const user = userEvent.setup();
    const [store] = await sdk.query({
      kind: 'select',
      text: 'Store requests marked true',
    });
    await sdk.act([{ ref: store!.ref, action: 'setValue', args: ['coerce'] }]);
    expect(sdk.snapshot()).toContainEqual(
      expect.objectContaining({ ref: store!.ref, value: 'coerce' }),
    );
    expect(mutate).not.toHaveBeenCalled();

    await user.click(
      screen.getByRole('combobox', { name: 'Store requests marked true' }),
    );
    const popup = screen.getByTestId('select-popup');
    await user.click(
      await within(popup).findByRole('option', { name: 'Reject the request' }),
    );
    await user.click(screen.getByRole('button', { name: 'Save changes' }));

    expect(mutate).toHaveBeenCalledWith(
      {
        id: 'principal-1',
        expected_revision: 7,
        openai_oauth_compat: { sampling: 'reject', store_true: 'reject' },
      },
      expect.any(Object),
    );
  });

  it('inherits the server drop default for the prompt-cache and system-message fields', () => {
    renderCard();
    for (const key of [
      'prompt_cache_breakpoint',
      'prompt_cache_options',
      'system_message_type',
    ]) {
      const row = screen.getByTestId(`openai-oauth-compat-row-${key}`);
      expect(row.textContent, key).toContain(
        'Inherit (server: Ignore the unsupported option)',
      );
      expect(row.textContent, key).not.toContain('Override');
    }
  });

  it('shows a non-default server policy as the inherited value', () => {
    vi.spyOn(queries, 'useConfigEditor').mockReturnValue({
      data: {
        effective_config: {
          openai_oauth_compat: {
            ...effectivePolicy,
            prompt_cache_breakpoint: 'passthrough',
            system_message_type: 'reject',
          },
        },
      },
      isLoading: false,
    } as never);
    renderCard();

    expect(
      screen.getByTestId('openai-oauth-compat-row-prompt_cache_breakpoint')
        .textContent,
    ).toContain('Inherit (server: Forward unchanged)');
    expect(
      screen.getByTestId('openai-oauth-compat-row-system_message_type')
        .textContent,
    ).toContain('Inherit (server: Reject the request)');
  });

  it('saves passthrough and reject overrides and drops a key returned to inherit', async () => {
    const sdk = createSdkTestAgent();
    renderCard({
      ...mockPrincipal,
      openai_oauth_compat: {
        sampling: 'reject',
        prompt_cache_options: 'reject',
      },
    });
    const user = userEvent.setup();

    await user.click(
      screen.getByRole('combobox', { name: 'Prompt cache breakpoints' }),
    );
    await user.click(
      await within(screen.getByTestId('select-popup')).findByRole('option', {
        name: 'Forward unchanged',
      }),
    );
    const [systemType] = await sdk.query({
      kind: 'select',
      text: 'System message type',
    });
    const [options] = await sdk.query({
      kind: 'select',
      text: 'Implicit prompt cache options',
    });
    await sdk.act([
      { ref: systemType!.ref, action: 'setValue', args: ['reject'] },
      { ref: options!.ref, action: 'setValue', args: [''] },
    ]);
    expect(
      screen.getByTestId('openai-oauth-compat-row-prompt_cache_breakpoint')
        .textContent,
    ).toContain('Override');

    await user.click(screen.getByRole('button', { name: 'Save changes' }));

    expect(mutate).toHaveBeenCalledWith(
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

  it('resets all overrides with a null payload after confirmation', () => {
    renderCard();

    fireEvent.click(screen.getByRole('button', { name: 'Reset to defaults' }));
    expect(
      screen.getByText('Reset OpenAI compatibility settings?'),
    ).toBeDefined();
    fireEvent.click(screen.getByRole('button', { name: 'Reset all' }));

    expect(mutate).toHaveBeenCalledWith(
      {
        id: 'principal-1',
        expected_revision: 7,
        openai_oauth_compat: null,
      },
      expect.any(Object),
    );
  });
});
