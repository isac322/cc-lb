import { cleanup, render, screen } from '@testing-library/react';
import { Input } from '@ui-sdk/react/input';
import { useState } from 'react';
import { afterEach, expect, it, vi } from 'vitest';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { CheckboxInput } from './NativeControls';
import { Field } from './primitives';

afterEach(cleanup);

it('keeps the label, own description and application error linked across updates', async () => {
  const user = createSdkUser();
  const field = (error?: string) => (
    <Field
      label="Address"
      hint="Use HTTPS"
      labelHelp="Server URL"
      error={error}
      required
    >
      <Input id="endpoint" aria-describedby="units" />
    </Field>
  );
  const { rerender } = render(field());
  const input = screen.getByRole('textbox', { name: /Address/ });
  expect(input.id).toBe('endpoint');
  expect(input.hasAttribute('required')).toBe(true);
  expect(input.getAttribute('aria-required')).toBe('true');
  const hint = screen.getByText('Use HTTPS');
  expect(input.getAttribute('aria-describedby')?.split(' ')).toEqual([
    'units',
    hint.id,
  ]);
  await user.click(screen.getByText('Address'));
  expect(document.activeElement).toBe(input);
  rerender(field('Invalid URL'));
  expect(input.getAttribute('aria-invalid')).toBe('true');
  expect(input.getAttribute('aria-describedby')?.split(' ')).toEqual([
    'units',
    screen.getByText('Invalid URL').id,
  ]);
  expect(hint.isConnected).toBe(false);
});

it('exposes the same mixed selection to assistive technology and the SDK', async () => {
  const user = createSdkUser();
  const { rerender } = render(
    <CheckboxInput aria-label="All keys" indeterminate checked={false} />,
  );
  const control = screen.getByRole<HTMLInputElement>('checkbox', {
    name: 'All keys',
  });
  expect(control.indeterminate).toBe(true);
  const [mixed] = await user.sdk.query({ kind: 'checkbox', text: 'All keys' });
  expect(mixed.checked).toBe('indeterminate');
  rerender(<CheckboxInput aria-label="All keys" checked />);
  expect(control.indeterminate).toBe(false);
  expect(control.checked).toBe(true);
  const [selected] = await user.sdk.query({
    kind: 'checkbox',
    text: 'All keys',
  });
  expect(selected.checked).toBe(true);
  expect(selected.ref).toBe(mixed.ref);
});

it('preserves native checkbox selection, form submission and agent activation', async () => {
  const user = createSdkUser();
  const changed = vi.fn();
  function Form() {
    const [checked, setChecked] = useState(false);
    return (
      <form aria-label="Access">
        <label>
          Allow
          <CheckboxInput
            name="permission"
            value="granted"
            checked={checked}
            onChange={(event) => {
              setChecked(event.target.checked);
              changed(event.target.checked);
            }}
          />
        </label>
      </form>
    );
  }
  render(<Form />);
  const box = screen.getByRole('checkbox', { name: 'Allow' });
  const form = screen.getByRole('form') as HTMLFormElement;
  await user.click(screen.getByText('Allow'));
  expect(new FormData(form).getAll('permission')).toEqual(['granted']);
  box.focus();
  await user.keyboard(' ');
  expect(new FormData(form).has('permission')).toBe(false);
  await user.sdk.act([{ ref: 'Allow', action: 'setChecked', args: [true] }]);
  expect(changed.mock.calls).toEqual([[true], [false], [true]]);
  expect(new FormData(form).getAll('permission')).toEqual(['granted']);
});
