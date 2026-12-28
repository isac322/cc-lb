import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { renderRouted } from '../../../lib/test-utils/routed';
import { createSdkUser } from '../../../lib/test-utils/ui-sdk';
import { RangeControl, type RangeValue } from '../RangeControl';

const start = () =>
  screen.getByRole<HTMLInputElement>('textbox', { name: 'Range start' });

async function openCustom(value: RangeValue<'24h'>, since?: number) {
  const onChange = vi.fn();
  const user = createSdkUser();
  renderRouted(
    <RangeControl<'24h'>
      value={value}
      presets={[{ value: '24h', label: '24h' }]}
      onChange={onChange}
      allowCustom
      bounds={{ since }}
    />,
  );
  await user.click(screen.getByRole('button', { name: 'Custom time range' }));
  await screen.findByRole('textbox', { name: 'Range start' });
  return { onChange, user };
}

it('starts from what the preset covers, and a picked day only fills the field', async () => {
  const since = Math.floor(Date.now() / 1000) - 86_400;
  const { onChange, user } = await openCustom('24h', since);
  const before = start().value;
  expect(before).not.toBe('');
  await user.click(screen.getByRole('button', { name: 'From calendar' }));
  const grid = await screen.findByRole('grid');
  const day = within(grid)
    .getAllByRole('button')
    .find((button) =>
      /\b10, \d{4}/.test(button.getAttribute('aria-label') ?? ''),
    );
  await user.click(day as HTMLElement);
  await waitFor(() => expect(start().value).not.toBe(before));
  expect(onChange).not.toHaveBeenCalled();
  // The time that was there stays.
  expect(start().value.slice(-5)).toBe(before.slice(-5));
});

it('Enter applies, a start in the future does not', async () => {
  const { onChange } = await openCustom('24h');
  const apply = screen.getByRole('button', { name: 'Apply' });
  expect(apply.getAttribute('aria-disabled')).toBe('true');
  const submit = (value: string) => {
    fireEvent.change(start(), { target: { value } });
    fireEvent.submit(start());
  };
  submit('2999-01-01 00:00');
  expect(screen.getByText('Must be in the past')).toBeDefined();
  expect(onChange).not.toHaveBeenCalled();
  submit('2020-01-01 00:00');
  expect(onChange).toHaveBeenCalledOnce();
});
