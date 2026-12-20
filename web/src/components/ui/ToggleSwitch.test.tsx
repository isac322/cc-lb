import { cleanup, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createSdkTestAgent, createSdkUser } from '../../lib/test-utils/ui-sdk';
import { ToggleSwitch } from './primitives';

const label = 'Weekly digest';

function checkbox() {
  const control = screen.getByRole('checkbox', { name: label });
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
  });
});
