import { cleanup, render, screen, waitFor } from '@testing-library/react';
import { checkPattern } from '@ui-sdk/core/testing';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { Field } from './primitives';
import { Select } from './Select';

describe('Select', () => {
  afterEach(cleanup);

  it('keeps a long selected label on one truncated line', () => {
    render(
      <Select
        value="1"
        options={[{ value: '1', label: 'One Long Label That Should Truncate' }]}
        onChange={() => {}}
        allLabel="All"
        className="w-64"
      />,
    );

    const trigger = screen.getByRole('combobox');
    expect(trigger.className).toContain('shrink-0');

    const selectedValue = screen.getByText(
      'One Long Label That Should Truncate',
    );
    expect(selectedValue.className).toContain('truncate');
    expect(selectedValue.parentElement?.className).toContain('min-w-0');
    expect(selectedValue.parentElement?.className).toContain('overflow-hidden');
  });

  it('shows the placeholder when no option matches and reports picks', async () => {
    const onChange = vi.fn();
    render(
      <Select
        value=""
        options={[
          { value: 'en-US', label: 'English' },
          { value: 'ko-KR', label: 'Korean' },
        ]}
        onChange={onChange}
        placeholder="Choose a locale"
        aria-label="Locale"
      />,
    );

    const user = createSdkUser();
    const trigger = screen.getByRole('combobox', { name: 'Locale' });
    expect(trigger.textContent).toContain('Choose a locale');

    await user.click(trigger);
    // Without `allLabel` there is no synthetic "all" item.
    expect(await screen.findAllByRole('option')).toHaveLength(2);
    await user.click(await screen.findByRole('option', { name: 'Korean' }));
    expect(onChange).toHaveBeenCalledWith('ko-KR');
  });

  it('closes a Field select after pointer picks, including a repeated pick', async () => {
    const onChange = vi.fn();
    function LocaleSelect() {
      const [value, setValue] = useState('');
      return (
        <Field label="Locale" required>
          <Select
            required
            value={value}
            allLabel="Any locale"
            options={[{ value: 'ko-KR', label: 'Korean' }]}
            onChange={(next) => {
              onChange(next);
              setValue(next);
            }}
          />
        </Field>
      );
    }

    const user = createSdkUser();
    render(<LocaleSelect />);
    const trigger = screen.getByRole('combobox', { name: 'Locale' });

    expect(trigger.getAttribute('aria-required')).toBe('true');
    await user.click(trigger);
    const option = await screen.findByRole('option', { name: 'Korean' });
    expect(option.closest('label')).toBeNull();
    await user.click(option);
    expect(trigger.getAttribute('aria-expanded')).toBe('false');
    expect(screen.queryByRole('listbox')).toBeNull();
    expect(trigger.textContent).toContain('Korean');
    expect(onChange).toHaveBeenCalledExactlyOnceWith('ko-KR');

    await user.click(trigger);
    await user.click(
      await screen.findByRole('option', { name: 'Korean', selected: true }),
    );
    expect(trigger.getAttribute('aria-expanded')).toBe('false');
    expect(screen.queryByRole('listbox')).toBeNull();
    expect(onChange.mock.calls).toEqual([['ko-KR'], ['ko-KR']]);
  });

  it('skips disabled options, commits with Enter, and restores focus after selection and Escape', async () => {
    const onChange = vi.fn();
    function LocaleSelect() {
      const [value, setValue] = useState('en-US');
      return (
        <Select
          value={value}
          options={[
            { value: 'en-US', label: 'English' },
            { value: 'fr-FR', label: 'French', disabled: true },
            { value: 'ko-KR', label: 'Korean' },
          ]}
          onChange={(next) => {
            onChange(next);
            setValue(next);
          }}
          aria-label="Locale"
        />
      );
    }

    const user = createSdkUser();
    const { sdk: agent } = user;
    render(<LocaleSelect />);
    const trigger = screen.getByRole('combobox', { name: 'Locale' });
    await user.tab();
    expect(document.activeElement).toBe(trigger);
    await user.keyboard('{Enter}');

    const english = await screen.findByRole('option', {
      name: 'English',
      selected: true,
    });
    const korean = screen.getByRole('option', { name: 'Korean' });
    await waitFor(() => expect(document.activeElement).toBe(english));
    expect(await agent.query({ kind: 'select', text: 'Locale' })).toEqual([
      expect.objectContaining({
        component: 'select',
        value: 'en-US',
        open: true,
      }),
    ]);

    await user.keyboard('{ArrowDown}');
    expect(document.activeElement).toBe(korean);
    expect(onChange).not.toHaveBeenCalled();
    await user.keyboard('{Enter}');
    expect(onChange).toHaveBeenCalledExactlyOnceWith('ko-KR');
    await waitFor(() => {
      expect(screen.queryByRole('listbox')).toBeNull();
      expect(document.activeElement).toBe(trigger);
    });
    expect(trigger.textContent).toContain('Korean');
    expect(agent.snapshot()).toContainEqual(
      expect.objectContaining({
        component: 'select',
        label: 'Locale',
        value: 'ko-KR',
      }),
    );

    await user.keyboard('{Enter}');
    const selected = await screen.findByRole('option', {
      name: 'Korean',
      selected: true,
    });
    await waitFor(() => expect(document.activeElement).toBe(selected));
    await user.keyboard('{ArrowUp}');
    expect(document.activeElement).toBe(
      screen.getByRole('option', { name: 'English' }),
    );
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('listbox')).toBeNull();
      expect(document.activeElement).toBe(trigger);
    });
    expect(trigger.textContent).toContain('Korean');
    expect(onChange).toHaveBeenCalledTimes(1);

    await user.keyboard('{ArrowDown}');
    const listbox = await screen.findByRole('listbox', { name: 'Locale' });
    expect(trigger.getAttribute('aria-controls')).toBe(listbox.id);
    // This select moves DOM focus into its popup rather than using
    // aria-activedescendant on the trigger.
    await checkPattern(listbox, 'listbox');
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(screen.getAllByRole('option', { selected: true })).toEqual([
      screen.getByRole('option', { name: 'Korean' }),
    ]);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('listbox')).toBeNull());

    const [locale] = await agent.query({ kind: 'select', text: 'Locale' });
    expect(locale).toMatchObject({ open: false, value: 'ko-KR' });
    await agent.act([
      { ref: locale!.ref, action: 'setValue', args: ['en-US'] },
    ]);
    expect(trigger.textContent).toContain('English');
    expect(onChange.mock.calls).toEqual([['ko-KR'], ['en-US']]);
    expect(agent.snapshot()).toContainEqual(
      expect.objectContaining({ ref: locale!.ref, value: 'en-US' }),
    );
  });
});
