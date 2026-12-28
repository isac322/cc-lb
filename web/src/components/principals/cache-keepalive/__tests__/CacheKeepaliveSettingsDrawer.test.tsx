import {
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../../../lib/api';
import * as queries from '../../../../lib/queries';
import {
  pendingQuery,
  successQuery,
} from '../../../../lib/test-utils/hook-results';
import { renderRouted } from '../../../../lib/test-utils/routed';
import { createSdkTestAgent } from '../../../../lib/test-utils/ui-sdk';
import { CacheKeepaliveSettingsDrawer } from '../CacheKeepaliveSettingsDrawer';

type Config = NonNullable<queries.Principal['cache_keepalive']>;

const config: Config = {
  enabled: true,
  refresh_lead_time_5m_secs: 45,
  refresh_lead_time_1h_secs: 400,
  max_refreshes_per_session: 10,
  max_total_duration_secs: 7200,
  snapshot_max_bytes: 256_000,
  min_cache_tokens: 12_345,
  classifier: {
    openai_responses_enabled: true,
    extra_wait_for_user_tools: ['custom_tool'],
    treat_end_turn_as_ambiguous: true,
  },
};

const principalOf = (
  overrides: Partial<Config> = {},
  revision = 42,
): queries.Principal => ({
  id: 'p-123',
  name: 'Test Principal',
  kind: 'machine',
  enabled: true,
  revision,
  allowed_models: [],
  allowed_upstreams: [],
  default_limits: [],
  cache_keepalive: { ...config, ...overrides },
});

const SHORT = '5- and 30-minute caches: renew before expiry';
const LONG = '1-hour caches: renew before expiry';
const RENEWALS = 'Most renewals per session';
const DURATION = 'Longest time to keep a session warm';
const SIZE = 'Largest request to keep a copy of';

const mutate = vi.fn();
const field = (label: string) => screen.getByLabelText<HTMLInputElement>(label);
const type = (label: string, value: string) =>
  fireEvent.change(field(label), { target: { value } });
const saveButton = () => screen.getByRole('button', { name: 'Save changes' });
const save = () => fireEvent.click(saveButton());
const openAdvanced = () =>
  fireEvent.click(screen.getByRole('button', { name: /^Advanced/ }));
const failWith = (error: Error) =>
  mutate.mockImplementationOnce(
    (_vars: unknown, options: { onError: (error: Error) => void }) =>
      options.onError(error),
  );
const conflictError = () =>
  new ApiError(409, 'storage_conflict', null, 'principal revision changed');

const drawer = (
  principal = principalOf(),
  props: Partial<Parameters<typeof CacheKeepaliveSettingsDrawer>[0]> = {},
) => (
  <CacheKeepaliveSettingsDrawer
    open
    onOpenChange={() => {}}
    principal={principal}
    {...props}
  />
);

function mockLatest(principal: queries.Principal) {
  const refetch = vi.fn().mockResolvedValue({
    data: { principals: [principal] },
  });
  vi.mocked(queries.usePrincipals).mockReturnValue(
    successQuery({ principals: [principal] }, { refetch }) as never,
  );
  return refetch;
}

beforeEach(() => {
  mutate.mockReset();
  vi.spyOn(queries, 'useUpdatePrincipalCacheKeepalive').mockReturnValue({
    mutate,
    isPending: false,
  } as never);
  vi.spyOn(queries, 'usePrincipalWritePending').mockReturnValue(0);
  vi.spyOn(queries, 'usePrincipals').mockReturnValue(pendingQuery() as never);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('CacheKeepaliveSettingsDrawer', () => {
  it('shows the stored settings in their largest whole unit', () => {
    renderRouted(drawer());
    openAdvanced();
    for (const [label, value, unit] of [
      [SHORT, '45', 'seconds'],
      [LONG, '400', 'seconds'],
      [DURATION, '2', 'hours'],
      [SIZE, '250', 'KB'],
    ]) {
      expect(field(label).value).toBe(value);
      expect(
        screen.getByRole('combobox', { name: `${label}, unit` }).textContent,
      ).toContain(unit);
    }
    expect(field(RENEWALS).value).toBe('10');
    expect(screen.getByText('custom_tool')).toBeDefined();
    for (const name of [
      'Keep idle caches alive',
      'Renew OpenAI Responses caches',
      'Treat a finished turn as unclear',
    ]) {
      expect(screen.getByRole('switch', { name, checked: true })).toBeDefined();
    }
  });

  it('shows the defaults for a principal without settings', () => {
    renderRouted(drawer({ ...principalOf(), cache_keepalive: null }));
    openAdvanced();
    expect(
      [SHORT, LONG, RENEWALS, DURATION, SIZE].map(
        (label) => field(label).value,
      ),
    ).toEqual(['10', '5', '4', '4', '8']);
    expect(
      screen.getByRole('switch', {
        name: 'Renew OpenAI Responses caches',
        checked: false,
      }),
    ).toBeDefined();
  });

  it('saves the edit with every other stored value and the opening revision', () => {
    renderRouted(drawer());
    expect(saveButton().hasAttribute('disabled')).toBe(true);
    type(SHORT, '50');
    type(DURATION, '1.5');
    save();
    expect(mutate).toHaveBeenCalledExactlyOnceWith(
      {
        id: 'p-123',
        expected_revision: 42,
        cache_keepalive: {
          ...config,
          refresh_lead_time_5m_secs: 50,
          max_total_duration_secs: 5400,
        },
      },
      expect.any(Object),
    );
  });

  it('keeps the number and changes its meaning when the unit changes', async () => {
    const user = userEvent.setup();
    renderRouted(drawer());
    await user.click(
      screen.getByRole('combobox', { name: `${DURATION}, unit` }),
    );
    await user.click(await screen.findByRole('option', { name: 'minutes' }));
    expect(field(DURATION).value).toBe('2');
    save();
    expect(mutate.mock.lastCall?.[0].cache_keepalive).toMatchObject({
      max_total_duration_secs: 120,
    });
  });

  it('turns OpenAI renewals off without turning keepalive off', async () => {
    const sdk = createSdkTestAgent();
    renderRouted(drawer());
    const [openai] = await sdk.query({
      kind: 'switch',
      text: 'Renew OpenAI Responses caches',
    });
    expect(openai).toMatchObject({ checked: true });
    await sdk.act([{ ref: openai!.ref, action: 'setChecked', args: [false] }]);
    expect(mutate).not.toHaveBeenCalled();
    const [button] = await sdk.query({ kind: 'button', text: 'Save changes' });
    await sdk.act([{ ref: button!.ref, action: 'press' }]);
    expect(mutate.mock.lastCall?.[0].cache_keepalive).toEqual({
      ...config,
      classifier: { ...config.classifier, openai_responses_enabled: false },
    });
  });

  it('adds tools on Enter, comma and leaving the field, without repeats', async () => {
    const user = userEvent.setup();
    renderRouted(drawer());
    openAdvanced();
    const tools = field('More tools that wait for a person');
    await user.type(tools, 'ask{Enter}custom_tool{Enter}review,confirm');
    await user.tab();
    await user.click(screen.getByRole('button', { name: 'Remove ask' }));
    save();
    expect(
      mutate.mock.lastCall?.[0].cache_keepalive.classifier
        .extra_wait_for_user_tools,
    ).toEqual(['custom_tool', 'review', 'confirm']);
  });

  it('keeps the draft over live updates and starts fresh when reopened', () => {
    const newer = principalOf({ refresh_lead_time_5m_secs: 10 }, 43);
    const view = renderRouted(drawer());
    type(SHORT, '77');
    view.rerender(drawer(newer));
    expect(field(SHORT).value).toBe('77');
    save();
    expect(mutate.mock.lastCall?.[0]).toMatchObject({
      expected_revision: 42,
      cache_keepalive: { refresh_lead_time_5m_secs: 77 },
    });

    view.rerender(drawer(newer, { open: false }));
    view.rerender(drawer(newer));
    expect(field(SHORT).value).toBe('10');
    type(SHORT, '11');
    save();
    expect(mutate.mock.lastCall?.[0]).toMatchObject({ expected_revision: 43 });
  });

  it('never carries a draft over to another principal', () => {
    const view = renderRouted(drawer());
    type(SHORT, '77');
    view.rerender(
      drawer({
        ...principalOf({ refresh_lead_time_5m_secs: 88 }, 9),
        id: 'p-456',
      }),
    );
    expect(field(SHORT).value).toBe('88');
    type(RENEWALS, '3');
    save();
    expect(mutate.mock.lastCall?.[0]).toMatchObject({
      id: 'p-456',
      expected_revision: 9,
      cache_keepalive: { refresh_lead_time_5m_secs: 88 },
    });
  });

  it('puts the stored values back on Reset', () => {
    renderRouted(drawer());
    type(SHORT, '999');
    fireEvent.click(screen.getByRole('button', { name: 'Reset' }));
    expect(field(SHORT).value).toBe('45');
    expect(saveButton().hasAttribute('disabled')).toBe(true);
  });

  it.each([
    [409, 'storage_conflict'],
    [409, 'stale_revision'],
    [412, 'precondition_failed'],
  ])(
    'puts my edits on top of the latest settings after HTTP %i %s',
    async (status, code) => {
      const onOpenChange = vi.fn();
      const refetch = mockLatest(
        principalOf({ refresh_lead_time_1h_secs: 301 }, 43),
      );
      failWith(new ApiError(status, code, null, code));
      renderRouted(drawer(principalOf(), { onOpenChange }));
      type(SHORT, '77');
      save();
      expect(refetch).toHaveBeenCalledOnce();
      expect(screen.getByRole('alert').textContent).toContain(
        'Test Principal was changed somewhere else',
      );
      expect(saveButton().hasAttribute('disabled')).toBe(true);
      expect(field(SHORT).value).toBe('77');
      expect(onOpenChange).not.toHaveBeenCalled();

      const keep = screen.getByRole('button', {
        name: 'Load latest and keep my changes',
      });
      await waitFor(() => expect(keep.hasAttribute('disabled')).toBe(false));
      fireEvent.click(keep);
      save();
      expect(mutate.mock.lastCall?.[0]).toEqual({
        id: 'p-123',
        expected_revision: 43,
        cache_keepalive: {
          ...config,
          refresh_lead_time_5m_secs: 77,
          refresh_lead_time_1h_secs: 301,
        },
      });
    },
  );

  it('names a setting both sides changed, or takes theirs', async () => {
    const latest = principalOf({ refresh_lead_time_5m_secs: 20 }, 43);
    mockLatest(latest);
    failWith(conflictError());
    renderRouted(drawer());
    type(SHORT, '77');
    save();
    const keep = screen.getByRole('button', {
      name: 'Load latest and keep my changes',
    });
    await waitFor(() => expect(keep.hasAttribute('disabled')).toBe(false));
    fireEvent.click(keep);
    expect(field(SHORT).value).toBe('77');
    expect(
      screen.getByText('Also changed somewhere else. Your value is kept.'),
    ).toBeDefined();

    failWith(conflictError());
    save();
    const discard = screen.getByRole('button', { name: 'Discard mine' });
    await waitFor(() => expect(discard.hasAttribute('disabled')).toBe(false));
    fireEvent.click(discard);
    expect(field(SHORT).value).toBe('20');
    expect(saveButton().hasAttribute('disabled')).toBe(true);
  });

  it('shows any other refusal in its own words and keeps the draft', () => {
    const onOpenChange = vi.fn();
    failWith(
      new ApiError(409, 'principal_in_use', null, 'Principal is in use'),
    );
    renderRouted(drawer(principalOf(), { onOpenChange }));
    type(SHORT, '77');
    save();
    expect(screen.getByText('Principal is in use')).toBeDefined();
    expect(screen.queryByText(/changed somewhere else/)).toBeNull();
    expect(field(SHORT).value).toBe('77');
    expect(onOpenChange).not.toHaveBeenCalled();
    save();
    expect(mutate).toHaveBeenCalledTimes(2);
  });

  it.each(['-5', ''])(
    'refuses "%s" as a number, says so, but accepts zero',
    async (typed) => {
      renderRouted(drawer());
      type(SHORT, typed);
      save();
      expect(mutate).not.toHaveBeenCalled();
      expect(screen.getByText('Enter a number, 0 or more.')).toBeDefined();
      expect(field(SHORT).value).toBe(typed);
      await waitFor(() => expect(document.activeElement).toBe(field(SHORT)));
      type(SHORT, '0');
      expect(screen.queryByText('Enter a number, 0 or more.')).toBeNull();
      save();
      expect(mutate.mock.lastCall?.[0].cache_keepalive).toMatchObject({
        refresh_lead_time_5m_secs: 0,
        refresh_lead_time_1h_secs: 400,
      });
    },
  );

  it.each(['', '-1'])(
    'opens Advanced on the wrong number "%s" and lets it be corrected',
    async (typed) => {
      const user = userEvent.setup();
      renderRouted(drawer());
      openAdvanced();
      type(SIZE, typed);
      openAdvanced();
      expect(screen.queryByLabelText(SIZE)).toBeNull();
      save();
      expect(mutate).not.toHaveBeenCalled();
      expect(field(SIZE).getAttribute('aria-invalid')).toBe('true');
      await waitFor(() => expect(document.activeElement).toBe(field(SIZE)));
      await user.clear(field(SIZE));
      await user.type(field(SIZE), '16');
      expect(document.activeElement).toBe(field(SIZE));
      expect(field(SIZE).value).toBe('16');
      save();
      expect(mutate).toHaveBeenCalledOnce();
    },
  );

  it('locks every control and stays open while saving', () => {
    const onOpenChange = vi.fn();
    vi.mocked(queries.useUpdatePrincipalCacheKeepalive).mockReturnValue({
      mutate,
      isPending: true,
    } as never);
    renderRouted(drawer(principalOf(), { onOpenChange }));
    openAdvanced();
    const dialog = screen.getByRole('dialog');
    const form = screen.getByTestId('cache-keepalive-settings-form');
    expect(form.getAttribute('aria-busy')).toBe('true');
    for (const control of [
      ...within(form).getAllByRole('spinbutton'),
      ...within(form).getAllByRole('switch'),
      screen.getByRole('button', { name: 'Remove custom_tool' }),
    ]) {
      expect(control.matches(':disabled')).toBe(true);
    }
    // Busy, but it keeps focus.
    expect(
      screen
        .getByRole('button', { name: 'Saving…' })
        .getAttribute('aria-disabled'),
    ).toBe('true');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }));
    fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });
    expect(onOpenChange).not.toHaveBeenCalled();
  });

  it('waits for another write to the principal, but can be closed', () => {
    const onOpenChange = vi.fn();
    vi.mocked(queries.usePrincipalWritePending).mockReturnValue(1);
    renderRouted(drawer(principalOf(), { onOpenChange }));
    expect(queries.usePrincipalWritePending).toHaveBeenCalledWith('p-123');
    const form = screen.getByTestId('cache-keepalive-settings-form');
    expect(form.hasAttribute('disabled')).toBe(true);
    expect(form.getAttribute('aria-busy')).toBe('false');
    save();
    expect(mutate).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it('asks before unsaved edits are thrown away', async () => {
    const onOpenChange = vi.fn();
    renderRouted(drawer(principalOf(), { onOpenChange }));
    type(SHORT, '77');
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onOpenChange).not.toHaveBeenCalled();
    fireEvent.click(
      await screen.findByRole('button', { name: 'Keep editing' }),
    );
    expect(field(SHORT).value).toBe('77');
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Discard changes' }),
    );
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(mutate).not.toHaveBeenCalled();
  });

  it('drops the edits on Cancel without asking', () => {
    const onOpenChange = vi.fn();
    renderRouted(drawer(principalOf(), { onOpenChange }));
    type(SHORT, '77');
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it.each([
    [SHORT, '300', 'Less than 5 minutes.'],
    [LONG, '3600', 'Less than 1 hour.'],
  ])('refuses to renew later than the cache lives: %s', (label, text, why) => {
    renderRouted(drawer());
    type(label, text);
    expect(screen.getByText(why)).toBeDefined();
    save();
    expect(mutate).not.toHaveBeenCalled();
    type(label, String(Number(text) - 1));
    expect(screen.queryByText(why)).toBeNull();
    save();
    expect(mutate).toHaveBeenCalledOnce();
  });

  it('saves on Enter in a field', () => {
    renderRouted(drawer());
    type(SHORT, '50');
    // Enter presses the submit button of the field's form.
    const { form } = field(SHORT);
    expect((saveButton() as HTMLButtonElement).form).toBe(form);
    fireEvent.submit(form as HTMLFormElement);
    expect(mutate).toHaveBeenCalledOnce();
  });

  it('splits a pasted list of tools', async () => {
    const user = userEvent.setup();
    renderRouted(drawer());
    openAdvanced();
    await user.click(field('More tools that wait for a person'));
    await user.paste('WebAsk, Confirm\nThird');
    save();
    expect(
      mutate.mock.lastCall?.[0].cache_keepalive.classifier
        .extra_wait_for_user_tools,
    ).toEqual(['custom_tool', 'WebAsk', 'Confirm', 'Third']);
  });

  it('closes after a save and gives focus back to its opener', async () => {
    mutate.mockImplementationOnce(
      (_vars: unknown, options: { onSuccess: () => void }) =>
        options.onSuccess(),
    );
    function Page() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Open
          </button>
          {drawer(principalOf(), { open, onOpenChange: setOpen })}
        </>
      );
    }
    renderRouted(<Page />);
    const opener = screen.getByRole('button', { name: 'Open' });
    opener.focus();
    fireEvent.click(opener);
    await screen.findByRole('dialog');
    type(SHORT, '50');
    save();
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(document.activeElement).toBe(opener);
  });
});
