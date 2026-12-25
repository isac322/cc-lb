import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { PrincipalDefaultLimit } from '../../lib/queries';
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
import { type CapDraft, LimitsEditor } from './LimitsEditor';

const formatter = new Intl.NumberFormat();
const decimal =
  formatter.formatToParts(1.9).find((part) => part.type === 'decimal')?.value ??
  '.';
const initialLimit: PrincipalDefaultLimit = {
  kind: 'requests',
  window_secs: 60,
  cap_micros: 100,
};

function renderEditor(initial: PrincipalDefaultLimit = initialLimit) {
  const user = userEvent.setup();
  const onSave = vi.fn<(limits: CapDraft[]) => void>();

  function Editor() {
    const [limits, setLimits] = useState<CapDraft[]>([initial]);
    return (
      <>
        <LimitsEditor value={limits} onChange={setLimits} />
        <button type="button" onClick={() => onSave(limits)}>
          Save limits
        </button>
      </>
    );
  }

  render(<Editor />);
  async function expectSavedAll(limits: CapDraft[]) {
    await user.click(screen.getByRole('button', { name: 'Save limits' }));
    expect(onSave).toHaveBeenCalledExactlyOnceWith(limits);
  }
  return {
    user,
    windowInput: screen.queryByLabelText<HTMLInputElement>(
      'Every (up to 7 days)',
    )!,
    expectSaved: (patch: Partial<CapDraft>) =>
      expectSavedAll([{ ...initial, ...patch }]),
    expectSavedAll,
  };
}

const unit = () =>
  screen.getByRole('combobox', { name: 'Every (up to 7 days), unit' });
const cap = () => screen.getByLabelText<HTMLInputElement>('At most');

async function choose(
  user: ReturnType<typeof userEvent.setup>,
  select: HTMLElement,
  name: string,
) {
  await user.click(select);
  await user.click(await screen.findByRole('option', { name }));
}

afterEach(cleanup);

describe('LimitsEditor', () => {
  // The field starts at "1 minute", so the typed number counts minutes.
  it.each([
    { text: '1.5', seconds: 90, error: null },
    { text: '120', seconds: 7200, error: null },
    { text: '0', seconds: 0, error: '1 second or more' },
    { text: '10081', seconds: 604_860, error: '7 days at most' },
  ])(
    'keeps the period "$text" as typed and says when it cannot be saved',
    async ({ text, seconds, error }) => {
      const { user, windowInput, expectSaved } = renderEditor();
      expect(windowInput.value).toBe('1');
      expect(unit().textContent).toBe('minute');
      await user.clear(windowInput);
      await user.type(windowInput, text);
      await user.keyboard('{Enter}');
      expect(document.activeElement).toBe(windowInput);
      expect(windowInput.value).toBe(text);

      await user.tab();
      expect(windowInput.value).toBe(text);
      expect(unit().textContent).toBe('minutes');
      if (error) expect(screen.getByText(error)).toBeDefined();
      expect(windowInput.hasAttribute('aria-invalid')).toBe(error !== null);
      await expectSaved({ window_secs: seconds });
    },
  );

  it('keeps the number when the unit of the period changes', async () => {
    const { user, windowInput, expectSaved } = renderEditor();
    await choose(user, unit(), 'day');
    expect(windowInput.value).toBe('1');
    await expectSaved({ window_secs: 86_400 });
  });

  it('does not take an emptied period for a second', async () => {
    const { user, windowInput, expectSaved } = renderEditor();
    await user.clear(windowInput);
    expect(windowInput.value).toBe('');
    await user.tab();
    expect(windowInput.value).toBe('');
    await expectSaved({ window_secs: null });
  });

  it.each([
    { from: 'requests', cap: 60, to: 'Cost (USD)', saved: 60_000_000 },
    { from: 'cost_usd', cap: 2_500_000, to: 'Requests', saved: 2 },
    { from: 'input_tokens', cap: 60, to: 'Output tokens', saved: 60 },
  ] as const)(
    'keeps the number on screen when $from becomes $to',
    async ({ from, cap: amount, to, saved }) => {
      const { user } = renderEditor({
        kind: from,
        window_secs: 60,
        cap_micros: amount,
      });
      const kind = screen.getByRole('combobox', { name: 'Limits' });
      await choose(user, kind, to);
      const shown = to === 'Cost (USD)' ? 'At most (USD)' : 'At most';
      expect(screen.getByLabelText<HTMLInputElement>(shown).value).toBe(
        formatter.format(to === 'Cost (USD)' ? saved / 1_000_000 : saved),
      );
    },
  );

  it('does not take an emptied amount for 0', async () => {
    const { user, expectSaved } = renderEditor();
    await user.clear(cap());
    await user.tab();
    expect(cap().value).toBe('');
    await expectSaved({ cap_micros: null });
  });

  it('asks no period for requests at once and stops at the server maximum', async () => {
    const { user, expectSaved } = renderEditor({
      kind: 'concurrent',
      window_secs: 60,
      cap_micros: 5,
    });
    expect(screen.queryByLabelText(/^Every/)).toBeNull();
    await user.clear(cap());
    await user.type(cap(), '9999999999');
    await expectSaved({ cap_micros: 4_294_967_295 });
  });

  it('gives requests at once a valid period when it becomes a rate', async () => {
    const { user } = renderEditor({
      kind: 'concurrent',
      window_secs: 0,
      cap_micros: 5,
    });
    await choose(
      user,
      screen.getByRole('combobox', { name: 'Limits' }),
      'Requests',
    );
    expect(
      screen.getByLabelText<HTMLInputElement>('Every (up to 7 days)').value,
    ).toBe('1');
    expect(unit().textContent).toBe('minute');
  });

  it('adds caps and removes the chosen one', async () => {
    const { user, expectSavedAll } = renderEditor();
    await user.click(screen.getByRole('button', { name: 'Add cap' }));
    expect(screen.getAllByRole('group')).toHaveLength(2);
    const added = within(
      screen.getByRole('group', { name: 'Cap 2' }),
    ).getByLabelText<HTMLInputElement>('At most');
    expect(added.value).toBe('');
    expect(document.activeElement).toBe(added);
    await user.click(
      within(screen.getByRole('group', { name: 'Cap 1' })).getByRole('button', {
        name: 'Remove the requests cap',
      }),
    );
    await expectSavedAll([
      { kind: 'requests', window_secs: 60, cap_micros: null },
    ]);
  });

  it.each([
    { keys: '{Alt>}{ArrowUp}{/Alt}', text: `1${decimal}9`, saved: 2 },
    { keys: '{Alt>}{ArrowDown}{/Alt}', text: '2', saved: 1 },
    { keys: '{Shift>}{ArrowUp}{/Shift}', text: `1${decimal}9`, saved: 11 },
    { keys: '{Shift>}{ArrowDown}{/Shift}', text: `21${decimal}9`, saved: 11 },
    { keys: '{Home}', text: '25', saved: 0 },
    { keys: '{Home}{ArrowDown}', text: '25', saved: 0 },
  ])(
    'steps the typed amount "$text" with $keys',
    async ({ keys, text, saved }) => {
      const { user, expectSaved } = renderEditor();
      await user.clear(cap());
      await user.type(cap(), text);
      await user.keyboard(keys);
      expect(cap().value).toBe(formatter.format(saved));
      await expectSaved({ cap_micros: saved });
    },
  );

  it('sets the amount through the SDK', async () => {
    const sdk = createSdkTestAgent();
    const { expectSaved } = renderEditor();
    const [amount] = await sdk.query({ kind: 'number-input', text: 'At most' });
    expect(amount).toMatchObject({ value: 100 });
    await sdk.act([{ ref: amount!.ref, action: 'setValue', args: [250] }]);
    await expectSaved({ cap_micros: 250 });
  });

  it('floors a fractional request cap when saving', async () => {
    const { user, expectSaved } = renderEditor();
    const cap = screen.getByLabelText<HTMLInputElement>('At most');
    const text = `1${decimal}9`;
    await user.clear(cap);
    await user.type(cap, text);
    expect(cap.value).toBe(text);

    await expectSaved({ cap_micros: 1 });
    expect(cap.value).toBe(formatter.format(1));
  });

  it('saves a fractional dollar cap to the microdollar even when the display rounds', async () => {
    const { user, expectSaved } = renderEditor({
      ...initialLimit,
      kind: 'cost_usd',
    });
    const cap = screen.getByLabelText<HTMLInputElement>('At most (USD)');
    const text = `1${decimal}234567`;
    await user.clear(cap);
    await user.type(cap, text);
    expect(cap.value).toBe(text);

    await expectSaved({ cap_micros: 1_234_567 });
    expect(cap.value).toBe(formatter.format(1.234567));
  });
});
