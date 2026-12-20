import { cleanup, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { PrincipalDefaultLimit } from '../../lib/queries';
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
import { LimitsEditor } from './LimitsEditor';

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
  const onSave = vi.fn<(limits: PrincipalDefaultLimit[]) => void>();

  function Editor() {
    const [limits, setLimits] = useState([initial]);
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
  return {
    user,
    windowInput: screen.getByLabelText<HTMLInputElement>('Window (sec)'),
    async expectSaved(patch: Partial<PrincipalDefaultLimit>) {
      await user.click(screen.getByRole('button', { name: 'Save limits' }));
      expect(onSave).toHaveBeenCalledExactlyOnceWith([
        { ...initial, ...patch },
      ]);
    },
  };
}

const windowEntries = [
  { text: '0', seconds: 1 },
  { text: '999999', seconds: 604_800 },
  { text: `1${decimal}9`, seconds: 1 },
];

afterEach(cleanup);

describe('LimitsEditor', () => {
  it.each(windowEntries)(
    'keeps "$text" visible on Enter until the window field blurs',
    async ({ text, seconds }) => {
      const { user, windowInput, expectSaved } = renderEditor();
      await user.clear(windowInput);
      await user.type(windowInput, text);
      expect(windowInput.value).toBe(text);

      await user.keyboard('{Enter}');
      expect(document.activeElement).toBe(windowInput);
      expect(windowInput.value).toBe(text);

      await expectSaved({ window_secs: seconds });
      expect(windowInput.value).toBe(formatter.format(seconds));
    },
  );

  it.each(windowEntries)(
    'formats "$text" to the saved window on blur without Enter',
    async ({ text, seconds }) => {
      const { user, windowInput, expectSaved } = renderEditor();
      await user.clear(windowInput);
      await user.type(windowInput, text);
      expect(windowInput.value).toBe(text);

      await user.tab();
      expect(document.activeElement).not.toBe(windowInput);
      expect(windowInput.value).toBe(formatter.format(seconds));
      await expectSaved({ window_secs: seconds });
    },
  );

  it.each(windowEntries)(
    'jumps straight to the window minimum with Home after typing "$text"',
    async ({ text }) => {
      const { user, windowInput, expectSaved } = renderEditor();
      await user.clear(windowInput);
      await user.type(windowInput, text);

      await user.keyboard('{Home}');
      expect(windowInput.value).toBe(formatter.format(1));
      await expectSaved({ window_secs: 1 });
    },
  );

  it.each([
    { keys: '{Alt>}{ArrowUp}{/Alt}', text: `1${decimal}9`, seconds: 2 },
    { keys: '{Alt>}{ArrowDown}{/Alt}', text: '2', seconds: 1 },
    { keys: '{Shift>}{ArrowUp}{/Shift}', text: `1${decimal}9`, seconds: 11 },
    { keys: '{Shift>}{ArrowDown}{/Shift}', text: `21${decimal}9`, seconds: 11 },
  ])(
    'steps the typed window "$text" with $keys before normalizing it',
    async ({ keys, text, seconds }) => {
      const { user, windowInput, expectSaved } = renderEditor();
      await user.clear(windowInput);
      await user.type(windowInput, text);

      await user.keyboard(keys);
      expect(windowInput.value).toBe(formatter.format(seconds));
      await expectSaved({ window_secs: seconds });
    },
  );

  it('keeps the window between one second and seven days when stepping', async () => {
    const { user, windowInput, expectSaved } = renderEditor();
    await user.click(windowInput);

    await user.keyboard('{Home}{ArrowDown}');
    expect(windowInput.value).toBe(formatter.format(1));
    await user.keyboard('{ArrowUp}');
    expect(windowInput.value).toBe(formatter.format(2));

    await user.keyboard('{End}{Shift>}{ArrowUp}{/Shift}');
    expect(windowInput.value).toBe(formatter.format(604_800));
    await user.keyboard('{ArrowDown}');
    expect(windowInput.value).toBe(formatter.format(604_799));
    await expectSaved({ window_secs: 604_799 });
  });

  it('changes the window through the SDK and saves the resulting limit', async () => {
    const sdk = createSdkTestAgent();
    const { expectSaved } = renderEditor();
    const [windowField] = await sdk.query({
      kind: 'number-input',
      text: 'Window (sec)',
    });
    expect(windowField).toMatchObject({ value: 60 });

    await sdk.act([
      { ref: windowField!.ref, action: 'setValue', args: [604_800] },
    ]);
    expect(sdk.snapshot()).toContainEqual(
      expect.objectContaining({ ref: windowField!.ref, value: 604_800 }),
    );
    await expectSaved({ window_secs: 604_800 });
  });

  it('floors a fractional request cap when saving', async () => {
    const { user, expectSaved } = renderEditor();
    const cap = screen.getByLabelText<HTMLInputElement>('Cap');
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
    const cap = screen.getByLabelText<HTMLInputElement>('Cap (USD)');
    const text = `1${decimal}234567`;
    await user.clear(cap);
    await user.type(cap, text);
    expect(cap.value).toBe(text);

    await expectSaved({ cap_micros: 1_234_567 });
    expect(cap.value).toBe(formatter.format(1.234567));
  });
});
