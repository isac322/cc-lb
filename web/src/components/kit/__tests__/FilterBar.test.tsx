import { fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { expect, it, vi } from 'vitest';
import { FilterBar, type FilterField, type FilterValue } from '../FilterBar';

// jsdom has no scrolling.
Element.prototype.scrollIntoView ??= () => {};

const HARNESSES = [
  { value: 'claude_code', label: 'Claude Code' },
  { value: 'codex', label: 'Codex' },
];
const FIELDS: FilterField[] = [
  {
    id: 'principal',
    label: 'Principal',
    options: [{ value: '1b429c00-aaaa', label: 'ada.park' }],
  },
  { id: 'harness', label: 'Harness', options: HARNESSES },
];

function Bar({
  value: initial = [],
  onChange = () => {},
}: {
  value?: FilterValue[];
  onChange?: (value: FilterValue[]) => void;
}) {
  const [value, setValue] = useState(initial);
  return (
    <FilterBar
      fields={FIELDS}
      value={value}
      onChange={(next) => {
        setValue(next);
        onChange(next);
      }}
      placeholder="Filter"
    />
  );
}

const input = () => screen.getByRole<HTMLInputElement>('combobox');

it('starts at the applied value when its chip is opened', () => {
  const onChange = vi.fn();
  render(
    <Bar
      value={[{ field: 'harness', value: 'codex', label: 'Codex' }]}
      onChange={onChange}
    />,
  );
  fireEvent.click(
    screen.getByRole('button', { name: 'Change filter Harness: Codex' }),
  );
  fireEvent.keyDown(input(), { key: 'Enter' });
  expect(onChange).toHaveBeenLastCalledWith([
    { field: 'harness', value: 'codex', label: 'Codex' },
  ]);
});

it('keeps typed text when the pointer goes elsewhere', () => {
  render(<Bar />);
  fireEvent.change(input(), { target: { value: 'clau' } });
  fireEvent.blur(input());
  expect(input().value).toBe('clau');
  expect(screen.queryByRole('option')).toBeNull();
});

it('does not match a person by a piece of the hidden ID', () => {
  render(<Bar />);
  fireEvent.change(input(), { target: { value: '429' } });
  expect(screen.queryByRole('option')).toBeNull();
  fireEvent.change(input(), { target: { value: '1b429c00' } });
  expect(screen.getByRole('option').textContent).toContain('ada.park');
});
