import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { type ObservedChange, observe } from '@ui-sdk/core/observe';
import { checkPattern } from '@ui-sdk/core/testing';
import { useState } from 'react';
import { afterEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { createSdkTestAgent, createSdkUser } from '../../lib/test-utils/ui-sdk';
import { ToggleSwitch } from './primitives';

const label = 'Weekly digest';

function checkbox() {
  const control = screen.getByRole('switch', { name: label });
  if (!(control instanceof HTMLInputElement)) {
    throw new Error('The switch must be a native checkbox');
  }
  return control;
}

function notificationForm() {
  const form = screen.getByRole('form', { name: 'Notifications' });
  if (!(form instanceof HTMLFormElement)) {
    throw new Error('Expected a native form');
  }
  return form;
}

function assertOnlyCheckbox(container: HTMLElement, form: HTMLFormElement) {
  const control = checkbox();
  expect(control.form).toBe(form);
  expect(form.elements.namedItem('digest')).toBe(control);
  expect(form.elements.item(0)).toBe(control);
  expect(form.elements).toHaveLength(1);
  const inputs = container.querySelectorAll('input[type="checkbox"]');
  expect(inputs).toHaveLength(1);
  expect(inputs.item(0)).toBe(control);
}

function watchCheckedChanges() {
  const changes: Array<Pick<ObservedChange, 'reason' | 'source' | 'value'>> =
    [];
  onTestFinished(
    observe(({ component, key, reason, source, value }) => {
      if (component === 'switch' && key === 'checked') {
        changes.push({ reason, source, value });
      }
    }),
  );
  return changes;
}

describe('ToggleSwitch', () => {
  afterEach(cleanup);

  it('registers only the labeled checkbox in its enclosing form', () => {
    const { container } = render(
      <form aria-label="Notifications">
        <ToggleSwitch label={label} name="digest" defaultChecked />
      </form>,
    );

    assertOnlyCheckbox(container, notificationForm());
  });

  it('registers only the labeled checkbox in an external form', () => {
    const { container } = render(
      <>
        <form aria-label="Notifications" id="notifications" />
        <ToggleSwitch
          form="notifications"
          label={label}
          name="digest"
          defaultChecked
        />
      </>,
    );
    const form = notificationForm();
    expect(form.contains(checkbox())).toBe(false);
    expect([...new FormData(form)]).toEqual([['digest', 'on']]);
    assertOnlyCheckbox(container, form);
  });

  it('serializes the checked value exactly once and omits the unchecked value', async () => {
    const user = createSdkUser();
    render(
      <form aria-label="Notifications">
        <ToggleSwitch label={label} name="digest" value="weekly" />
      </form>,
    );
    const form = notificationForm();

    expect([...new FormData(form)]).toEqual([]);
    await user.click(screen.getByText(label));
    expect([...new FormData(form)]).toEqual([['digest', 'weekly']]);
    await user.click(screen.getByText(label));
    expect([...new FormData(form)]).toEqual([]);
  });

  it('changes once per label click or Space on the focused checkbox', async () => {
    const user = createSdkUser();
    const changes = vi.fn<(checked: boolean) => void>();
    render(
      <ToggleSwitch
        label={label}
        onChange={(event) => changes(event.currentTarget.checked)}
      />,
    );
    const control = checkbox();

    await user.tab();
    expect(document.activeElement).toBe(control);
    await user.keyboard(' ');
    expect(control.checked).toBe(true);
    expect(changes.mock.calls).toEqual([[true]]);

    await user.click(screen.getByText(label));
    expect(control.checked).toBe(false);
    expect(changes.mock.calls).toEqual([[true], [false]]);
  });

  it('follows the native checkbox keyboard pattern and identifies its source', async () => {
    const observed = watchCheckedChanges();
    render(<ToggleSwitch label={label} />);
    const control = checkbox();

    await checkPattern(control, 'switch');
    expect(control.checked).toBe(false);
    expect(observed).toEqual([
      { reason: 'press', source: 'keyboard', value: true },
      { reason: 'press', source: 'keyboard', value: false },
    ]);

    act(() => control.click());
    expect(control.checked).toBe(true);
    expect(observed.slice(2)).toEqual([
      { reason: 'press', source: 'programmatic', value: true },
    ]);
  });

  it('emits only one native change from the named checkbox per activation', async () => {
    const user = createSdkUser();
    const changeTargets: (EventTarget | null)[] = [];
    render(
      <form aria-label="Notifications">
        <ToggleSwitch label={label} name="digest" />
      </form>,
    );
    const control = checkbox();
    notificationForm().addEventListener('change', (event) => {
      changeTargets.push(event.target);
    });

    await user.click(screen.getByText(label));
    expect(changeTargets).toHaveLength(1);
    expect(changeTargets[0]).toBe(control);
  });

  it('follows controlled checked and disabled updates without emitting extra changes', async () => {
    const user = createSdkUser();
    const changes = vi.fn<(checked: boolean) => void>();
    const formWithSwitch = (checked: boolean, disabled = false) => (
      <form aria-label="Notifications">
        <button type="button">Previous setting</button>
        <ToggleSwitch
          label={label}
          name="digest"
          checked={checked}
          disabled={disabled}
          onChange={(event) => changes(event.currentTarget.checked)}
        />
        <button type="button">Next setting</button>
      </form>
    );
    const { rerender } = render(formWithSwitch(false));
    const control = checkbox();
    const form = notificationForm();
    const previous = screen.getByRole('button', { name: 'Previous setting' });
    const next = screen.getByRole('button', { name: 'Next setting' });

    await user.click(screen.getByText(label));
    expect(changes.mock.calls).toEqual([[true]]);
    expect(control.checked).toBe(false);
    expect([...new FormData(form)]).toEqual([]);

    rerender(formWithSwitch(true));
    expect(control.checked).toBe(true);
    expect([...new FormData(form)]).toEqual([['digest', 'on']]);

    await act(async () => form.reset());
    expect(control.checked).toBe(true);
    expect([...new FormData(form)]).toEqual([['digest', 'on']]);
    expect(changes.mock.calls).toEqual([[true]]);

    rerender(formWithSwitch(true, true));
    expect(control.disabled).toBe(true);
    await user.click(screen.getByText(label));
    await user.click(previous);
    expect(document.activeElement).toBe(previous);
    await user.tab();
    expect(document.activeElement).toBe(next);
    await user.keyboard(' ');
    expect(control.checked).toBe(true);
    expect([...new FormData(form)]).toEqual([]);
    expect(changes.mock.calls).toEqual([[true]]);

    rerender(formWithSwitch(true));
    expect(control.disabled).toBe(false);
    await user.click(previous);
    await user.tab();
    expect(document.activeElement).toBe(control);
    await user.keyboard(' ');
    expect(control.checked).toBe(true);
    expect(changes.mock.calls).toEqual([[true], [false]]);
  });

  it('honors cancellation before mirroring an external form reset to the SDK', async () => {
    const observed = watchCheckedChanges();
    const user = createSdkUser();
    const onChange = vi.fn();
    const onNativeChange = vi.fn();
    const onNativeInput = vi.fn();
    const fixture = (defaultChecked?: boolean) => (
      <>
        <form aria-label="Notifications" id="notifications" />
        <ToggleSwitch
          form="notifications"
          label={label}
          name="digest"
          defaultChecked={defaultChecked}
          onChange={onChange}
        />
      </>
    );
    const { rerender } = render(fixture(true));
    const form = notificationForm();
    const control = checkbox();
    form.addEventListener('reset', (event) => event.preventDefault(), {
      once: true,
    });
    control.addEventListener('change', onNativeChange);
    control.addEventListener('input', onNativeInput);

    await user.click(screen.getByText(label));
    expect(control.checked).toBe(false);
    expect(observed).toHaveLength(1);
    await act(async () => form.reset());
    expect([...new FormData(form)]).toEqual([]);
    expect(await user.sdk.query({ kind: 'switch', text: label })).toEqual([
      expect.objectContaining({ checked: false }),
    ]);
    expect(observed).toHaveLength(1);

    await act(async () => form.reset());
    expect(control.checked).toBe(true);
    expect([...new FormData(form)]).toEqual([['digest', 'on']]);
    expect(await user.sdk.query({ kind: 'switch', text: label })).toEqual([
      expect.objectContaining({ checked: true }),
    ]);

    rerender(fixture());
    await act(async () => form.reset());
    expect(control.checked).toBe(false);
    expect([...new FormData(form)]).toEqual([]);
    expect(await user.sdk.query({ kind: 'switch', text: label })).toEqual([
      expect.objectContaining({ checked: false }),
    ]);
    expect(observed.slice(1)).toEqual([
      { reason: 'reset', source: 'programmatic', value: true },
      { reason: 'reset', source: 'programmatic', value: false },
    ]);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onNativeChange).toHaveBeenCalledTimes(1);
    expect(onNativeInput).toHaveBeenCalledTimes(1);
  });

  it('blocks native and SDK activation inside a disabled fieldset', async () => {
    const observed = watchCheckedChanges();
    const user = createSdkUser();
    const onChange = vi.fn();
    const fixture = (disabled: boolean) => (
      <form aria-label="Notifications">
        <button type="button">Previous setting</button>
        <fieldset disabled={disabled}>
          <ToggleSwitch label={label} name="digest" onChange={onChange} />
        </fieldset>
        <button type="button">Next setting</button>
      </form>
    );
    const { rerender } = render(fixture(true));
    const form = notificationForm();
    const control = checkbox();
    const previous = screen.getByRole('button', { name: 'Previous setting' });
    const next = screen.getByRole('button', { name: 'Next setting' });
    const steps = [{ ref: label, action: 'setChecked', args: [true] }];

    expect(control.matches(':disabled')).toBe(true);
    await user.click(screen.getByText(label));
    await user.click(previous);
    await user.tab();
    expect(document.activeElement).toBe(next);
    const [disabled] = await user.sdk.query({ kind: 'switch', text: label });
    expect(disabled.actions).not.toContain('setChecked');
    await expect(user.sdk.act(steps)).rejects.toThrow(/takes no setChecked/);
    expect(control.checked).toBe(false);
    expect([...new FormData(form)]).toEqual([]);
    expect(onChange).not.toHaveBeenCalled();
    expect(observed).toEqual([]);

    rerender(fixture(false));
    await user.click(previous);
    await user.tab();
    expect(document.activeElement).toBe(control);
    await user.sdk.act(steps);
    expect(control.checked).toBe(true);
    expect([...new FormData(form)]).toEqual([['digest', 'on']]);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(observed).toEqual([
      { reason: 'imperative', source: 'agent', value: true },
    ]);
  });

  it('keeps the help button independent while the visible label still works', async () => {
    const user = createSdkUser();
    const showHelp = vi.fn();
    const changes = vi.fn();
    render(
      <ToggleSwitch
        label={label}
        labelHelp={
          <button type="button" onClick={showHelp}>
            About weekly digests
          </button>
        }
        onChange={changes}
      />,
    );
    const control = checkbox();
    const help = screen.getByRole('button', { name: 'About weekly digests' });

    await user.click(help);
    expect(document.activeElement).toBe(help);
    expect(showHelp).toHaveBeenCalledTimes(1);
    expect(control.checked).toBe(false);
    expect(changes).not.toHaveBeenCalled();

    await user.keyboard(' ');
    expect(showHelp).toHaveBeenCalledTimes(2);
    expect(control.checked).toBe(false);
    expect(changes).not.toHaveBeenCalled();

    await user.click(screen.getByText(label));
    expect(control.checked).toBe(true);
    expect(changes).toHaveBeenCalledTimes(1);
    expect(showHelp).toHaveBeenCalledTimes(2);
  });

  it('reports an SDK setChecked outcome that agrees with the controlled checkbox and form', async () => {
    const observed = watchCheckedChanges();
    const changes = vi.fn<(checked: boolean) => void>();
    const agent = createSdkTestAgent();

    function ControlledSwitch() {
      const [checked, setChecked] = useState(false);
      return (
        <form aria-label="Notifications">
          <ToggleSwitch
            label={label}
            name="digest"
            checked={checked}
            onChange={(event) => {
              changes(event.currentTarget.checked);
              setChecked(event.currentTarget.checked);
            }}
          />
        </form>
      );
    }

    render(<ControlledSwitch />);
    const control = checkbox();
    expect(await agent.query({ kind: 'switch', text: label })).toEqual([
      expect.objectContaining({
        label,
        checked: false,
        actions: expect.arrayContaining(['setChecked']),
      }),
    ]);

    const step = { ref: label, action: 'setChecked', args: [true] };
    const result = await agent.act([step]);
    expect(result.steps[0]?.changes).toContainEqual(
      expect.objectContaining({
        component: 'switch',
        label,
        key: 'checked',
        value: true,
      }),
    );
    expect(control.checked).toBe(true);
    expect([...new FormData(notificationForm())]).toEqual([['digest', 'on']]);
    expect(changes.mock.calls).toEqual([[true]]);

    const repeated = await agent.act([step]);
    expect(repeated.steps[0]?.changes ?? []).toEqual([]);
    expect(control.checked).toBe(true);
    expect(changes.mock.calls).toEqual([[true]]);
    expect(observed).toEqual([
      { reason: 'imperative', source: 'agent', value: true },
    ]);
  });

  it('keeps focus and ignores presses while its write runs', () => {
    const onChange = vi.fn();
    const view = (loading: boolean) => (
      <ToggleSwitch
        aria-label="Keepalive"
        checked
        loading={loading}
        onChange={onChange}
      />
    );
    const { rerender } = render(view(false));
    const input = screen.getByRole<HTMLInputElement>('switch');
    input.focus();
    rerender(view(true));
    expect(document.activeElement).toBe(input);
    expect(input.getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(input);
    expect(onChange).not.toHaveBeenCalled();
    expect(input.checked).toBe(true);
    rerender(view(false));
    fireEvent.click(input);
    expect(onChange).toHaveBeenCalledOnce();
  });
});
