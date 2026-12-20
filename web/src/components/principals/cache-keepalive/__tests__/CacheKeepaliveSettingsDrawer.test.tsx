import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { useState } from 'react';
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  type Mock,
  vi,
} from 'vitest';

vi.mock('sonner', () => ({
  toast: {
    error: vi.fn(),
    success: vi.fn(),
  },
}));

import { toast } from 'sonner';
import { ApiError } from '../../../../lib/api';
import * as queries from '../../../../lib/queries';
import { createSdkTestAgent } from '../../../../lib/test-utils/ui-sdk';
import { CacheKeepaliveSettingsDrawer } from '../CacheKeepaliveSettingsDrawer';

const mockPrincipal: queries.Principal = {
  id: 'p-123',
  name: 'Test Principal',
  kind: 'machine',
  enabled: true,
  revision: 42,
  allowed_models: [],
  allowed_upstreams: [],
  default_limits: [],
  cache_keepalive: {
    enabled: true,
    refresh_lead_time_5m_secs: 45,
    refresh_lead_time_1h_secs: 400,
    max_refreshes_per_session: 10,
    max_total_duration_secs: 7200,
    snapshot_max_bytes: 256000,
    min_cache_tokens: 12345,
    classifier: {
      openai_responses_enabled: true,
      extra_wait_for_user_tools: ['custom_tool'],
      treat_end_turn_as_ambiguous: true,
    },
  },
};

const mockPrincipalEmpty: queries.Principal = {
  ...mockPrincipal,
  cache_keepalive: null,
};
function freshPrincipal(): queries.Principal {
  return structuredClone(mockPrincipal);
}
function renderWithProviders(ui: React.ReactElement) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>,
  );
}

describe('CacheKeepaliveSettingsDrawer', () => {
  let mutateMock: Mock;
  afterEach(() => {
    cleanup();
    document.body.innerHTML = '';
    vi.restoreAllMocks();
  });

  beforeEach(() => {
    mutateMock = vi.fn();
    vi.mocked(toast.error).mockReset();
    vi.mocked(toast.success).mockReset();
    vi.spyOn(queries, 'useUpdatePrincipalCacheKeepalive').mockReturnValue({
      mutate: mutateMock,
      isPending: false,
    } as unknown as ReturnType<
      typeof queries.useUpdatePrincipalCacheKeepalive
    >);
    vi.spyOn(queries, 'usePrincipalWritePending').mockReturnValue(0);
  });

  it('renders exact field labels, helper text, and buttons', () => {
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipal}
      />,
    );

    const dialog = screen.getByRole('dialog', {
      name: 'Cache keepalive settings',
    });
    expect(within(dialog).getAllByText('Test Principal')[0]).toBeDefined();
    expect(within(dialog).getByRole('button', { name: 'Close' })).toBeDefined();

    expect(screen.getAllByText('Cache keepalive enabled')[0]).toBeDefined();
    const shortLead = screen.getByLabelText(
      'Renewal lead time · 5m / 30m',
    ) as HTMLInputElement;
    const longLead = screen.getByLabelText(
      'Renewal lead time · 1h / 12h',
    ) as HTMLInputElement;
    expect(shortLead.value).toBe('45');
    expect(longLead.value).toBe('400');
    expect(shortLead.getAttribute('min')).toBe('0');
    expect(longLead.getAttribute('min')).toBe('0');
    expect(screen.getByText('Seconds (= 45s)')).toBeDefined();
    expect(screen.getByText('Seconds (= 400s)')).toBeDefined();
    expect(
      screen.getByRole('button', { name: 'Renewal lead time · 5m / 30m info' }),
    ).toBeDefined();
    expect(
      screen.getByRole('button', { name: 'Renewal lead time · 1h / 12h info' }),
    ).toBeDefined();
    expect(screen.queryByText(/5m TTL|1h TTL/)).toBeNull();
    expect(screen.getAllByText('Max renewals per session')[0]).toBeDefined();
    expect(screen.getAllByText('Max total duration')[0]).toBeDefined();
    expect(screen.getByText('Seconds. = 2h')).toBeDefined();
    expect(screen.getAllByText('Snapshot max bytes')[0]).toBeDefined();
    expect(screen.getByText('= 250 KiB')).toBeDefined();
    expect(screen.getByText('Extra wait-for-user tools')).toBeDefined();
    expect(screen.getAllByPlaceholderText('Add tool...')[0]).toBeDefined();
    expect(screen.getByText('Press Enter to add')).toBeDefined();
    expect(screen.getByText('Treat end of turn as ambiguous')).toBeDefined();
    expect(
      screen.getByRole('button', {
        name: 'Treat end of turn as ambiguous info',
      }),
    ).toBeDefined();

    expect(screen.getAllByText('Reset')[0]).toBeDefined();
    expect(screen.getAllByText('Save changes')[0]).toBeDefined();
  });

  it('keeps dual-horizon lead labels static across provider configs and OpenAI switch toggles', () => {
    const assertLeadCopy = () => {
      expect(
        screen.getByLabelText('Renewal lead time · 5m / 30m'),
      ).toBeDefined();
      expect(
        screen.getByLabelText('Renewal lead time · 1h / 12h'),
      ).toBeDefined();
      expect(screen.getByText('Seconds (= 45s)')).toBeDefined();
      expect(screen.getByText('Seconds (= 400s)')).toBeDefined();
      expect(screen.queryByText(/5m TTL|1h TTL/)).toBeNull();
    };

    for (const config of [
      {
        allowed_models: ['claude-sonnet-4-6'],
        openai_responses_enabled: false,
      },
      {
        allowed_models: ['gpt-5.6'],
        openai_responses_enabled: true,
      },
      {
        allowed_models: ['claude-sonnet-4-6', 'gpt-5.6'],
        openai_responses_enabled: true,
      },
    ]) {
      const principal = freshPrincipal();
      principal.allowed_models = config.allowed_models;
      principal.cache_keepalive!.classifier!.openai_responses_enabled =
        config.openai_responses_enabled;
      const { unmount } = renderWithProviders(
        <CacheKeepaliveSettingsDrawer
          open
          onOpenChange={() => {}}
          principal={principal}
        />,
      );
      const openaiSwitch = screen.getByRole('switch', {
        name: 'OpenAI Responses GPT-5.6+ keepalive',
      }) as HTMLInputElement;

      expect(openaiSwitch.checked).toBe(config.openai_responses_enabled);
      assertLeadCopy();
      fireEvent.click(openaiSwitch);
      expect(openaiSwitch.checked).toBe(!config.openai_responses_enabled);
      assertLeadCopy();
      fireEvent.click(openaiSwitch);
      expect(openaiSwitch.checked).toBe(config.openai_responses_enabled);
      assertLeadCopy();
      unmount();
    }
  });

  it('helper text follows the edited values', () => {
    cleanup();
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipal}
      />,
    );

    fireEvent.change(screen.getByLabelText('Max total duration'), {
      target: { value: '14400' },
    });
    expect(screen.getByText('Seconds. = 4h')).toBeDefined();
    fireEvent.change(screen.getByLabelText('Snapshot max bytes'), {
      target: { value: String(2 * 1024 * 1024) },
    });
    expect(screen.getByText('= 2 MiB')).toBeDefined();
  });

  it('toggles have role switch and reflect the stored config', () => {
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={freshPrincipal()}
      />,
    );

    const enabledSwitch = screen.getByRole('switch', {
      name: 'Cache keepalive enabled',
    }) as HTMLInputElement;
    expect(enabledSwitch.checked).toBe(true);

    const treatAmbiguousSwitch = screen.getByRole('switch', {
      name: 'Treat end of turn as ambiguous',
    }) as HTMLInputElement;
    expect(treatAmbiguousSwitch.checked).toBe(true);
  });

  it('populates fields from principal config', () => {
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipal}
      />,
    );

    const inputs = screen.getAllByRole('spinbutton') as HTMLInputElement[];
    expect(inputs[0].value).toBe('45'); // lead5m
    expect(inputs[1].value).toBe('400'); // lead1h
    expect(inputs[2].value).toBe('10'); // maxRenewals
    expect(inputs[3].value).toBe('7200'); // maxDuration
    expect(inputs[4].value).toBe('256000'); // snapshotBytes

    expect(screen.getAllByText('custom_tool')[0]).toBeDefined();
  });

  it('populates default values when config is null', () => {
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipalEmpty}
      />,
    );

    const inputs = screen.getAllByRole('spinbutton') as HTMLInputElement[];
    expect(inputs[0].value).toBe('10');
    expect(inputs[1].value).toBe('300');
    expect(inputs[2].value).toBe('4');
    expect(inputs[3].value).toBe('14400');
    expect(inputs[4].value).toBe('8388608');
    expect(
      (
        screen.getByLabelText(
          'Renewal lead time · 5m / 30m',
        ) as HTMLInputElement
      ).value,
    ).toBe('10');
    expect(
      (
        screen.getByLabelText(
          'Renewal lead time · 1h / 12h',
        ) as HTMLInputElement
      ).value,
    ).toBe('300');
    expect(screen.getByText('Seconds (= 10s)')).toBeDefined();
    expect(screen.getByText('Seconds (= 5m)')).toBeDefined();
  });

  it('calls update mutation on save', async () => {
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={freshPrincipal()}
      />,
    );

    const inputs = screen.getAllByRole('spinbutton') as HTMLInputElement[];
    fireEvent.change(inputs[0], { target: { value: '50' } });

    const saveButtons = screen.getAllByText('Save changes');
    fireEvent.click(saveButtons[saveButtons.length - 1]);

    expect(mutateMock).toHaveBeenCalledWith(
      {
        id: 'p-123',
        expected_revision: 42,
        cache_keepalive: {
          enabled: true,
          refresh_lead_time_5m_secs: 50,
          refresh_lead_time_1h_secs: 400,
          max_refreshes_per_session: 10,
          max_total_duration_secs: 7200,
          snapshot_max_bytes: 256000,
          min_cache_tokens: 12345,
          classifier: {
            openai_responses_enabled: true,
            extra_wait_for_user_tools: ['custom_tool'],
            treat_end_turn_as_ambiguous: true,
          },
        },
      },
      expect.any(Object),
    );
  });

  it('enables OpenAI Responses keepalive from the default-off toggle', () => {
    const principal = freshPrincipal();
    principal.cache_keepalive!.classifier!.openai_responses_enabled = false;
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={principal}
      />,
    );
    fireEvent.click(
      screen.getByRole('switch', {
        name: 'OpenAI Responses GPT-5.6+ keepalive',
      }),
    );
    fireEvent.click(screen.getAllByText('Save changes').at(-1)!);
    expect(mutateMock).toHaveBeenCalledWith(
      expect.objectContaining({
        cache_keepalive: expect.objectContaining({
          classifier: expect.objectContaining({
            openai_responses_enabled: true,
          }),
        }),
      }),
      expect.any(Object),
    );
  });

  it('disables OpenAI Responses keepalive through the SDK without disabling other keepalive', async () => {
    const sdk = createSdkTestAgent();
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open
        onOpenChange={() => {}}
        principal={freshPrincipal()}
      />,
    );

    const [openai] = await sdk.query({
      kind: 'switch',
      text: 'OpenAI Responses GPT-5.6+ keepalive',
    });
    expect(openai).toMatchObject({ checked: true });
    await sdk.act([{ ref: openai!.ref, action: 'setChecked', args: [false] }]);
    expect(
      screen.getByRole('switch', {
        name: 'OpenAI Responses GPT-5.6+ keepalive',
        checked: false,
      }),
    ).toBeDefined();
    expect(mutateMock).not.toHaveBeenCalled();

    const [save] = await sdk.query({ kind: 'button', text: 'Save changes' });
    await sdk.act([{ ref: save!.ref, action: 'press' }]);
    expect(mutateMock).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({
        id: 'p-123',
        expected_revision: 42,
        cache_keepalive: expect.objectContaining({
          enabled: true,
          classifier: expect.objectContaining({
            openai_responses_enabled: false,
          }),
        }),
      }),
      expect.any(Object),
    );
  });

  it('keeps a same-principal draft and its opening revision until the drawer is reopened', () => {
    const latestPrincipal: queries.Principal = {
      ...mockPrincipal,
      revision: 43,
      cache_keepalive: {
        ...mockPrincipal.cache_keepalive!,
        refresh_lead_time_5m_secs: 10,
      },
    };
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const drawer = (open: boolean, principal: queries.Principal) => (
      <QueryClientProvider client={queryClient}>
        <CacheKeepaliveSettingsDrawer
          open={open}
          onOpenChange={() => {}}
          principal={principal}
        />
      </QueryClientProvider>
    );
    const { rerender } = render(drawer(true, mockPrincipal));

    const initialInputs = screen.getAllByRole(
      'spinbutton',
    ) as HTMLInputElement[];
    fireEvent.change(initialInputs[0], { target: { value: '77' } });

    rerender(drawer(true, latestPrincipal));

    const liveInputs = screen.getAllByRole('spinbutton') as HTMLInputElement[];
    expect(liveInputs[0].value).toBe('77');
    fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
    expect(mutateMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        id: 'p-123',
        expected_revision: 42,
        cache_keepalive: expect.objectContaining({
          refresh_lead_time_5m_secs: 77,
        }),
      }),
      expect.any(Object),
    );

    mutateMock.mockClear();
    rerender(drawer(false, latestPrincipal));
    rerender(drawer(true, latestPrincipal));

    const reopenedInputs = screen.getAllByRole(
      'spinbutton',
    ) as HTMLInputElement[];
    expect(reopenedInputs[0].value).toBe('10');
    fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
    expect(mutateMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        id: 'p-123',
        expected_revision: 43,
        cache_keepalive: expect.objectContaining({
          refresh_lead_time_5m_secs: 10,
        }),
      }),
      expect.any(Object),
    );
  });

  it('starts a fresh draft and revision when the open principal identity changes', () => {
    const otherPrincipal: queries.Principal = {
      ...mockPrincipal,
      id: 'p-456',
      name: 'Other Principal',
      revision: 9,
      cache_keepalive: {
        ...mockPrincipal.cache_keepalive!,
        refresh_lead_time_5m_secs: 88,
      },
    };
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const { rerender } = render(
      <QueryClientProvider client={queryClient}>
        <CacheKeepaliveSettingsDrawer
          open={true}
          onOpenChange={() => {}}
          principal={mockPrincipal}
        />
      </QueryClientProvider>,
    );
    const initialInputs = screen.getAllByRole(
      'spinbutton',
    ) as HTMLInputElement[];
    fireEvent.change(initialInputs[0], { target: { value: '77' } });

    rerender(
      <QueryClientProvider client={queryClient}>
        <CacheKeepaliveSettingsDrawer
          open={true}
          onOpenChange={() => {}}
          principal={otherPrincipal}
        />
      </QueryClientProvider>,
    );

    const otherInputs = screen.getAllByRole('spinbutton') as HTMLInputElement[];
    expect(otherInputs[0].value).toBe('88');
    fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
    expect(mutateMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        id: 'p-456',
        expected_revision: 9,
        cache_keepalive: expect.objectContaining({
          refresh_lead_time_5m_secs: 88,
        }),
      }),
      expect.any(Object),
    );
  });

  it('resets fields on reset click', () => {
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipal}
      />,
    );

    const inputs = screen.getAllByRole('spinbutton') as HTMLInputElement[];
    fireEvent.change(inputs[0], { target: { value: '999' } });
    expect(inputs[0].value).toBe('999');

    const resetButtons = screen.getAllByText('Reset');
    fireEvent.click(resetButtons[resetButtons.length - 1]);
    expect(inputs[0].value).toBe('45');
  });

  it('handles the backend storage conflict without discarding the draft', () => {
    const onOpenChange = vi.fn();
    mutateMock.mockImplementation(
      (_vars: unknown, options: { onError: (err: Error) => void }) => {
        options.onError(
          new ApiError(
            409,
            'storage_conflict',
            {
              error: 'storage_conflict',
              message: 'principal revision changed',
            },
            'principal revision changed',
          ),
        );
      },
    );

    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={onOpenChange}
        principal={mockPrincipal}
      />,
    );

    const inputs = screen.getAllByRole('spinbutton') as HTMLInputElement[];
    fireEvent.change(inputs[0], { target: { value: '77' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));

    expect(mutateMock).toHaveBeenCalledWith(
      expect.objectContaining({
        expected_revision: 42,
        cache_keepalive: expect.objectContaining({
          refresh_lead_time_5m_secs: 77,
        }),
      }),
      expect.any(Object),
    );
    expect(inputs[0].value).toBe('77');
    expect(onOpenChange).not.toHaveBeenCalled();
    expect(toast.error).toHaveBeenCalledWith(
      'Principal was modified by another user. Review the latest revision before saving again.',
    );
  });
  it('merges latest server config into preserved edits before retrying a conflict', async () => {
    const sdk = createSdkTestAgent();
    const latestPrincipal: queries.Principal = {
      ...mockPrincipal,
      revision: 43,
      cache_keepalive: {
        ...mockPrincipal.cache_keepalive!,
        refresh_lead_time_1h_secs: 301,
      },
    };
    const refetch = vi.fn().mockResolvedValue({
      data: { principals: [latestPrincipal] },
    });
    vi.spyOn(queries, 'usePrincipals').mockReturnValue({
      data: { principals: [latestPrincipal] },
      refetch,
    } as never);
    mutateMock
      .mockImplementationOnce(
        (_vars: unknown, options: { onError: (error: Error) => void }) => {
          options.onError(
            new ApiError(
              409,
              'stale_revision',
              { error: 'stale_revision' },
              'stale revision',
            ),
          );
        },
      )
      .mockImplementationOnce(() => undefined);

    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipal}
      />,
    );

    const inputs = screen.getAllByRole('spinbutton') as HTMLInputElement[];
    fireEvent.change(inputs[0], { target: { value: '77' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => {
      const useLatest = screen.getByRole('button', {
        name: 'Use latest revision',
      });
      expect(useLatest.hasAttribute('disabled')).toBe(false);
    });
    const [save] = await sdk.query({ kind: 'button', text: 'Save changes' });
    expect(save).toMatchObject({ disabled: true, actions: [] });
    expect(screen.getByRole('alert').textContent).toContain(
      'Your edits are preserved',
    );
    expect(inputs[0].value).toBe('77');
    fireEvent.click(
      screen.getByRole('button', { name: 'Use latest revision' }),
    );
    expect(sdk.snapshot()).toContainEqual(
      expect.objectContaining({
        ref: save!.ref,
        actions: expect.arrayContaining(['press']),
      }),
    );
    fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));

    expect(mutateMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        expected_revision: 43,
        cache_keepalive: expect.objectContaining({
          refresh_lead_time_5m_secs: 77,
          refresh_lead_time_1h_secs: 301,
          classifier: expect.objectContaining({
            openai_responses_enabled: true,
          }),
        }),
      }),
      expect.any(Object),
    );
    vi.mocked(queries.usePrincipals).mockRestore();
  });

  it.each([
    [412, 'precondition_failed'],
    [409, 'stale_revision'],
  ])('keeps legacy conflict handling for HTTP %i %s', (status, code) => {
    mutateMock.mockImplementation(
      (_vars: unknown, options: { onError: (err: Error) => void }) => {
        options.onError(new ApiError(status, code, { error: code }, code));
      },
    );

    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipal}
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));

    expect(toast.error).toHaveBeenCalledWith(
      'Principal was modified by another user. Review the latest revision before saving again.',
    );
  });

  it('surfaces an unrelated 409 error instead of treating every conflict as stale', () => {
    mutateMock.mockImplementation(
      (_vars: unknown, options: { onError: (err: Error) => void }) => {
        options.onError(
          new ApiError(
            409,
            'principal_in_use',
            { error: 'principal_in_use', message: 'Principal is in use' },
            'Principal is in use',
          ),
        );
      },
    );

    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipal}
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));

    expect(toast.error).toHaveBeenCalledWith('Principal is in use');
  });

  it('validates numeric inputs before saving', async () => {
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipal}
      />,
    );

    const input = screen.getByRole('spinbutton', {
      name: 'Renewal lead time · 5m / 30m',
    }) as HTMLInputElement;
    fireEvent.change(input, { target: { value: '-5' } });
    expect(input.validity.rangeUnderflow).toBe(true);

    const saveButtons = screen.getAllByText('Save changes');
    fireEvent.click(saveButtons[saveButtons.length - 1]);

    expect(mutateMock).not.toHaveBeenCalled();
  });

  it('keeps blank numeric drafts distinct from intentional zero', () => {
    cleanup();
    mutateMock.mockReset();
    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={() => {}}
        principal={mockPrincipal}
      />,
    );

    const dialog = screen.getByRole('dialog', {
      name: 'Cache keepalive settings',
    });
    const input = within(dialog).getAllByLabelText(
      'Renewal lead time · 5m / 30m',
    )[0] as HTMLInputElement;
    fireEvent.change(input, { target: { value: '' } });
    expect(input.value).toBe('');
    expect(within(dialog).getByText('Seconds (= —)')).toBeDefined();
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Save changes' }),
    );
    expect(mutateMock).not.toHaveBeenCalled();
    expect(toast.error).toHaveBeenCalledWith(
      'Numeric fields must be valid non-negative numbers',
    );

    fireEvent.change(input, { target: { value: '0' } });
    expect(input.value).toBe('0');
    expect(within(dialog).getByText('Seconds (= 0s)')).toBeDefined();
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Save changes' }),
    );
    expect(mutateMock).toHaveBeenCalledWith(
      expect.objectContaining({
        cache_keepalive: expect.objectContaining({
          refresh_lead_time_5m_secs: 0,
          refresh_lead_time_1h_secs: 400,
        }),
      }),
      expect.any(Object),
    );
  });
  it('locks every control and retains the drawer while saving', () => {
    cleanup();
    const onOpenChange = vi.fn();
    vi.mocked(queries.useUpdatePrincipalCacheKeepalive).mockReturnValue({
      mutate: mutateMock,
      isPending: true,
    } as never);

    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={onOpenChange}
        principal={mockPrincipal}
      />,
    );

    const drawer = screen.getByRole('dialog', {
      name: 'Cache keepalive settings',
    });
    const fieldset = screen.getByTestId('cache-keepalive-settings-form');
    expect(fieldset.hasAttribute('disabled')).toBe(true);
    expect(fieldset.getAttribute('aria-busy')).toBe('true');
    for (const control of [
      ...screen.getAllByRole('spinbutton'),
      ...screen.getAllByRole('switch'),
      screen.getByPlaceholderText('Add tool...'),
      screen.getByRole('button', { name: 'Remove custom_tool' }),
    ]) {
      expect(control.matches(':disabled')).toBe(true);
    }

    // The close control stays focusable; the drawer refuses to close while
    // the save is in flight.
    const close = within(drawer).getByRole('button', { name: 'Close' });
    const reset = screen.getByRole('button', { name: 'Reset' });
    const saving = screen.getByRole('button', { name: 'Saving...' });
    expect(reset.hasAttribute('disabled')).toBe(true);
    expect(saving.hasAttribute('disabled')).toBe(true);
    expect(saving.getAttribute('aria-busy')).toBe('true');
    expect(saving.querySelector('svg.animate-spin')).not.toBeNull();

    fireEvent.click(close);
    fireEvent.keyDown(drawer, { key: 'Escape', code: 'Escape' });

    expect(onOpenChange).not.toHaveBeenCalled();
    expect(
      screen.getByRole('dialog', { name: 'Cache keepalive settings' }),
    ).toBeDefined();
  });

  it('honors the same-principal write lock without claiming save progress', () => {
    const onOpenChange = vi.fn();
    cleanup();
    vi.mocked(queries.usePrincipalWritePending).mockReturnValue(1);

    renderWithProviders(
      <CacheKeepaliveSettingsDrawer
        open={true}
        onOpenChange={onOpenChange}
        principal={mockPrincipal}
      />,
    );

    expect(queries.usePrincipalWritePending).toHaveBeenCalledWith('p-123');

    const drawer = screen.getByRole('dialog', {
      name: 'Cache keepalive settings',
    });
    const fieldset = screen.getByTestId('cache-keepalive-settings-form');
    expect(fieldset.hasAttribute('disabled')).toBe(true);
    expect(fieldset.getAttribute('aria-busy')).toBe('false');
    expect(drawer.contains(fieldset)).toBe(true);

    const save = screen.getByRole('button', { name: 'Save changes' });
    expect(save.hasAttribute('disabled')).toBe(true);
    expect(save.getAttribute('aria-busy')).toBeNull();
    expect(
      screen.getByRole('button', { name: 'Reset' }).hasAttribute('disabled'),
    ).toBe(true);

    const close = within(drawer).getByRole('button', { name: 'Close' });
    expect(close.hasAttribute('disabled')).toBe(false);
    fireEvent.click(close);
    expect(onOpenChange).toHaveBeenCalledWith(false);

    fireEvent.click(save);
    expect(mutateMock).not.toHaveBeenCalled();
  });

  it('handles open/close and focus return', async () => {
    const Wrapper = () => {
      const [open, setOpen] = useState(false);
      return (
        <QueryClientProvider
          client={
            new QueryClient({ defaultOptions: { queries: { retry: false } } })
          }
        >
          <button data-testid="opener" onClick={() => setOpen(true)}>
            Open
          </button>
          <CacheKeepaliveSettingsDrawer
            open={open}
            onOpenChange={setOpen}
            principal={mockPrincipal}
          />
        </QueryClientProvider>
      );
    };
    render(<Wrapper />);

    const opener = screen.getByTestId('opener');
    opener.focus();
    fireEvent.click(opener);

    expect(
      await screen.findByRole('dialog', { name: 'Cache keepalive settings' }),
    ).toBeDefined();

    const closeBtns = screen.getAllByRole('button', { name: 'Close' });
    fireEvent.click(closeBtns[closeBtns.length - 1]);

    await waitFor(() => {
      expect(document.activeElement).toBe(opener);
    });
  });
});
