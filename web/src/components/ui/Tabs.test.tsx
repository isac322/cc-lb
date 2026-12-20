import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { checkSdkPattern, createSdkUser } from '../../lib/test-utils/ui-sdk';
import { Tabs, tabPanelProps } from './Tabs';

const EXTERNAL_ITEMS = [
  { value: 'first', label: 'First' },
  { value: 'disabled', label: 'Unavailable', disabled: true },
  { value: 'last', label: 'Last' },
] as const;

function TabsWithExternalPanels({
  activation,
}: {
  activation?: 'automatic' | 'manual';
}) {
  const [value, setValue] =
    useState<(typeof EXTERNAL_ITEMS)[number]['value']>('first');

  return (
    <div data-testid="external-tabs">
      <Tabs
        activation={activation}
        ariaLabel="External panels"
        idPrefix="external"
        items={EXTERNAL_ITEMS}
        value={value}
        onChange={setValue}
      />
      <div>
        {EXTERNAL_ITEMS.map((item) => (
          <div
            key={item.value}
            {...tabPanelProps('external', item.value)}
            hidden={item.value !== value}
          >
            {item.label} content
          </div>
        ))}
      </div>
    </div>
  );
}

describe('Tabs', () => {
  afterEach(cleanup);

  it('renders trailing outside role="tablist" while sharing the bar border', () => {
    render(
      <Tabs
        ariaLabel="Sections"
        data-testid="tabs-bar"
        value="config"
        onChange={() => {}}
        items={[
          { value: 'config', label: 'Configuration' },
          { value: 'setup', label: 'Automated setup' },
        ]}
        trailing={<a href="/connect">User onboarding in Connect</a>}
      />,
    );

    const bar = screen.getByTestId('tabs-bar');
    expect(bar.className).toContain('border-b');

    const tablist = screen.getByRole('tablist', { name: 'Sections' });
    const link = screen.getByRole('link', {
      name: 'User onboarding in Connect',
    });

    expect(bar.contains(link)).toBe(true);
    expect(tablist.contains(link)).toBe(false);
    expect(within(tablist).queryByRole('link')).toBeNull();
  });

  it('renders trailing outside <nav> in nav mode', () => {
    render(
      <Tabs
        mode="nav"
        ariaLabel="Views"
        data-testid="nav-tabs-bar"
        value="a"
        onChange={() => {}}
        items={[
          { value: 'a', label: 'First' },
          { value: 'b', label: 'Second' },
        ]}
        trailing={<button type="button">Auxiliary action</button>}
      />,
    );

    const bar = screen.getByTestId('nav-tabs-bar');
    const nav = screen.getByRole('navigation', { name: 'Views' });
    const auxBtn = screen.getByRole('button', { name: 'Auxiliary action' });

    expect(bar.contains(auxBtn)).toBe(true);
    expect(nav.contains(auxBtn)).toBe(false);
  });

  it('keeps roving arrow/Home/End keyboard focus strictly within tabs', () => {
    const onChangeSpy = vi.fn();
    function ControlledTabs() {
      const [val, setVal] = useState<'first' | 'second' | 'third'>('first');
      return (
        <Tabs
          ariaLabel="Keyboard tabs"
          value={val}
          onChange={(next) => {
            setVal(next);
            onChangeSpy(next);
          }}
          items={[
            { value: 'first', label: 'First' },
            { value: 'second', label: 'Second' },
            { value: 'third', label: 'Third' },
          ]}
          trailing={<a href="/other">Outside link</a>}
        />
      );
    }

    render(<ControlledTabs />);

    const first = screen.getByRole('tab', { name: 'First' });
    const second = screen.getByRole('tab', { name: 'Second' });
    const third = screen.getByRole('tab', { name: 'Third' });
    const link = screen.getByRole('link', { name: 'Outside link' });

    first.focus();
    fireEvent.keyDown(first, { key: 'ArrowRight' });
    expect(document.activeElement).toBe(second);
    expect(onChangeSpy).toHaveBeenCalledWith('second');

    fireEvent.keyDown(second, { key: 'End' });
    expect(document.activeElement).toBe(third);
    expect(onChangeSpy).toHaveBeenCalledWith('third');

    fireEvent.keyDown(third, { key: 'ArrowRight' });
    expect(document.activeElement).toBe(first);
    expect(document.activeElement).not.toBe(link);

    fireEvent.keyDown(first, { key: 'Home' });
    expect(document.activeElement).toBe(first);
  });

  it('passes the SDK tabs pattern with panels outside the bar', async () => {
    render(<TabsWithExternalPanels />);

    const tab = screen.getByRole('tab', { name: 'First', selected: true });
    const panel = screen.getByRole('tabpanel', { name: 'First' });
    const list = screen.getByRole('tablist', { name: 'External panels' });
    expect(list.contains(panel)).toBe(false);
    expect(tab.id).toBe('external-tab-first');
    expect(tab.getAttribute('aria-controls')).toBe('external-panel-first');
    expect(panel.id).toBe('external-panel-first');
    expect(panel.getAttribute('aria-labelledby')).toBe(tab.id);

    await checkSdkPattern(screen.getByTestId('external-tabs'), 'tabs');
  });

  it('moves manual focus past disabled tabs without selecting until activation', async () => {
    const user = createSdkUser();
    render(<TabsWithExternalPanels activation="manual" />);

    const first = screen.getByRole('tab', { name: 'First' });
    const last = screen.getByRole('tab', { name: 'Last' });
    await user.tab();
    expect(document.activeElement).toBe(first);

    await user.keyboard('{ArrowRight}');
    expect(document.activeElement).toBe(last);
    expect(screen.getByRole('tabpanel', { name: 'First' })).not.toBeNull();

    await user.keyboard('{Enter}');
    expect(screen.getByRole('tab', { name: 'Last', selected: true })).toBe(
      last,
    );
    expect(screen.getByRole('tabpanel', { name: 'Last' })).not.toBeNull();

    await user.keyboard('{Home} ');
    expect(document.activeElement).toBe(first);
    expect(screen.getByRole('tab', { name: 'First', selected: true })).toBe(
      first,
    );
  });

  it('keeps nav items in the regular tab order and activates with Enter', async () => {
    const user = createSdkUser();
    const onChange = vi.fn();
    render(
      <Tabs
        mode="nav"
        ariaLabel="Views"
        value="a"
        onChange={onChange}
        items={[
          { value: 'a', label: 'First' },
          { value: 'b', label: 'Second' },
        ]}
      />,
    );

    const first = screen.getByRole('button', { name: 'First' });
    const second = screen.getByRole('button', { name: 'Second' });
    expect(first.getAttribute('aria-current')).toBe('page');
    expect(screen.queryByRole('tablist')).toBeNull();
    await user.tab();
    expect(document.activeElement).toBe(first);
    await user.keyboard('{ArrowRight}');
    expect(document.activeElement).toBe(first);
    expect(onChange).not.toHaveBeenCalled();
    await user.tab();
    expect(document.activeElement).toBe(second);
    await user.keyboard('{Enter}');
    expect(onChange).toHaveBeenCalledExactlyOnceWith('b');
  });

  it('reveals a controlled selection using only the horizontal scroller', () => {
    const items = [
      { value: 'a', label: 'First' },
      { value: 'b', label: 'Second' },
    ] as const;
    const props = { ariaLabel: 'Overflowing tabs', items, onChange: vi.fn() };
    const { rerender } = render(<Tabs {...props} value="a" />);
    const scroller = screen.getByRole('tablist', { name: 'Overflowing tabs' });
    const second = screen.getByRole('tab', { name: 'Second' });

    Object.defineProperties(scroller, {
      clientWidth: { value: 100 },
      scrollWidth: { value: 240 },
    });
    Object.defineProperties(second, {
      offsetLeft: { value: 120 },
      offsetWidth: { value: 60 },
    });
    const focusBeforeSelection = document.activeElement;
    const pageScrollBeforeSelection = window.scrollY;

    rerender(<Tabs {...props} value="b" />);

    expect(scroller.scrollLeft).toBe(104);
    expect(document.activeElement).toBe(focusBeforeSelection);
    expect(window.scrollY).toBe(pageScrollBeforeSelection);
    expect(props.onChange).not.toHaveBeenCalled();
  });

  it('gives the horizontal scroller relative positioning so tab offsetLeft stays local', () => {
    render(
      <Tabs
        ariaLabel="Positioned tabs"
        value="a"
        onChange={() => {}}
        items={[
          { value: 'a', label: 'First' },
          { value: 'b', label: 'Second' },
        ]}
      />,
    );

    const scroller = screen.getByRole('tablist', { name: 'Positioned tabs' });
    expect(scroller.className).toContain('relative');
  });
});
