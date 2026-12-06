import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Tabs } from './Tabs';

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
