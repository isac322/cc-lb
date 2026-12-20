import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createSdkUser, focusSdk } from '../../lib/test-utils/ui-sdk';
import { CalendarPopover } from './CalendarPopover';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('CalendarPopover', () => {
  it('renders a labelled trigger with no calendar until opened', () => {
    render(
      <CalendarPopover
        value=""
        onPickDate={vi.fn()}
        triggerLabel="Since calendar"
      />,
    );
    const trigger = screen.getByLabelText('Since calendar');
    expect(trigger).toBeDefined();
    expect(trigger.className).toContain('w-6');
    expect(trigger.className).toContain('h-6');
    expect(trigger.className).toContain('lg:w-5');
    expect(trigger.className).toContain('lg:h-5');
    expect(screen.queryByRole('grid')).toBeNull();
  });

  it('opens a date-only calendar (no time input) on trigger click', async () => {
    const user = createSdkUser();
    render(
      <CalendarPopover
        value="2026-07-15 09:30"
        onPickDate={vi.fn()}
        triggerLabel="Since calendar"
      />,
    );
    await user.click(screen.getByRole('button', { name: 'Since calendar' }));
    expect(await screen.findByRole('grid')).toBeDefined();
    expect(document.querySelector('.rdp-root input')).toBeNull();
  });

  it('opens above the field so it does not cover following Custom actions', async () => {
    const user = createSdkUser();
    vi.stubGlobal(
      'visualViewport',
      Object.assign(new EventTarget(), { width: 1440, height: 900 }),
    );
    render(
      <CalendarPopover
        value="2026-07-15 09:30"
        onPickDate={vi.fn()}
        triggerLabel="Since calendar"
      />,
    );
    const trigger = screen.getByRole('button', { name: 'Since calendar' });
    // jsdom has no layout; give the SDK an anchor with room above it.
    vi.spyOn(trigger, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(200, 400, 20, 20),
    );
    await user.click(trigger);

    const calendar = await screen.findByRole('dialog', {
      name: 'Since calendar',
    });
    await waitFor(() => expect(calendar.getAttribute('data-side')).toBe('top'));
  });

  it('uses the accessible Modal below the desktop breakpoint and returns focus on Escape', async () => {
    const onEscape = vi.fn();
    const user = createSdkUser();
    vi.stubGlobal(
      'matchMedia',
      vi.fn(() => ({
        matches: false,
        media: '(min-width: 1024px)',
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      })),
    );
    render(
      <CalendarPopover
        value="2026-07-15 09:30"
        onPickDate={vi.fn()}
        onEscape={onEscape}
        triggerLabel="Since calendar"
      />,
    );
    const trigger = screen.getByRole('button', { name: 'Since calendar' });
    await user.click(trigger);

    const dialog = await screen.findByRole('dialog', { name: 'Choose date' });
    expect(
      within(dialog).getByRole('heading', { name: 'Choose date' }),
    ).toBeDefined();
    expect(within(dialog).getByRole('grid')).toBeDefined();
    const close = within(dialog).getByRole('button', { name: 'Close dialog' });
    await waitFor(() => expect(document.activeElement).toBe(close));

    await user.keyboard('{Escape}');
    expect(onEscape).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      expect(screen.queryByRole('grid')).toBeNull();
      expect(document.activeElement).toBe(trigger);
    });
  });

  it('opens with the keyboard, moves focus inside, and returns it on Escape without picking a date', async () => {
    const onEscape = vi.fn();
    const onPickDate = vi.fn();
    const user = createSdkUser();
    const { sdk: agent } = user;
    render(
      <CalendarPopover
        value="2026-07-15 09:30"
        onPickDate={onPickDate}
        onEscape={onEscape}
        triggerLabel="Since calendar"
      />,
    );

    const trigger = screen.getByRole('button', { name: 'Since calendar' });
    await user.tab();
    expect(document.activeElement).toBe(trigger);
    await user.keyboard('{Enter}');
    const calendar = await screen.findByRole('dialog', {
      name: 'Since calendar',
    });
    expect(
      within(calendar).getByRole('grid', { name: 'July 2026' }),
    ).toBeDefined();
    await waitFor(() =>
      expect(calendar.contains(document.activeElement)).toBe(true),
    );
    expect(
      await agent.query({ kind: 'popover', text: 'Since calendar' }),
    ).toEqual([expect.objectContaining({ component: 'popover', open: true })]);

    await user.keyboard('{Escape}');
    expect(onEscape).toHaveBeenCalledTimes(1);
    expect(onPickDate).not.toHaveBeenCalled();
    await waitFor(() => {
      expect(screen.queryByRole('grid')).toBeNull();
      expect(document.activeElement).toBe(trigger);
    });
  });

  it('calls onPickDate with a YYYY-MM-DD string when a day is clicked', async () => {
    const onPickDate = vi.fn<(iso: string) => void>();
    const user = createSdkUser();
    render(
      <CalendarPopover
        value="2026-07-15 09:30"
        onPickDate={onPickDate}
        triggerLabel="Since calendar"
      />,
    );
    await user.click(screen.getByRole('button', { name: 'Since calendar' }));

    const grid = await screen.findByRole('grid');
    const [calendar] = await user.sdk.query({ kind: 'calendar' });
    await user.sdk.act([{ ref: calendar!.ref, action: 'next' }]);
    expect(
      within(grid).getByRole('button', { name: /August 16, 2026/ }),
    ).toBeDefined();
    expect(onPickDate).not.toHaveBeenCalled();
    await user.sdk.act([{ ref: calendar!.ref, action: 'previous' }]);

    const day = within(grid).getByRole('button', { name: /July 16, 2026/ });
    await user.click(day);

    expect(onPickDate).toHaveBeenCalledExactlyOnceWith('2026-07-16');
    await waitFor(() => expect(screen.queryByRole('grid')).toBeNull());
  });

  it('keeps the calendar open without picking when the selected date is pressed again', async () => {
    const onPickDate = vi.fn();
    const user = createSdkUser();
    const { sdk: agent } = user;
    render(
      <CalendarPopover
        value="2026-07-15 09:30"
        onPickDate={onPickDate}
        triggerLabel="Since calendar"
      />,
    );
    await user.click(screen.getByRole('button', { name: 'Since calendar' }));
    await screen.findByRole('grid');

    const getSelectedDay = () => {
      const grid = screen.getByRole('grid');
      const cell = within(grid).getByRole('gridcell', { selected: true });
      return within(cell).getByRole('button', { name: /July 15, 2026/ });
    };

    const expectSelectionUnchanged = () => {
      expect(onPickDate).not.toHaveBeenCalled();
      expect(getSelectedDay()).toBeDefined();
      expect(agent.snapshot()).toContainEqual(
        expect.objectContaining({
          component: 'calendar',
          value: '2026-07-15',
        }),
      );
    };

    await user.click(getSelectedDay());
    expectSelectionUnchanged();

    focusSdk(getSelectedDay());
    await user.keyboard('{Enter}');
    expectSelectionUnchanged();
  });

  it('picks the next day with ArrowRight and Enter without reporting Escape', async () => {
    const onPickDate = vi.fn();
    const onEscape = vi.fn();
    const user = createSdkUser();
    render(
      <CalendarPopover
        value="2026-07-15 09:30"
        onPickDate={onPickDate}
        onEscape={onEscape}
        triggerLabel="Since calendar"
      />,
    );

    const trigger = screen.getByRole('button', { name: 'Since calendar' });
    await user.tab();
    await user.keyboard('{Enter}');
    const grid = await screen.findByRole('grid');
    const calendar = screen.getByRole('dialog', { name: 'Since calendar' });
    await waitFor(() =>
      expect(calendar.contains(document.activeElement)).toBe(true),
    );
    const selectedDay = within(grid).getByRole('gridcell', { selected: true });
    focusSdk(
      within(selectedDay).getByRole('button', { name: /July 15, 2026/ }),
    );

    await user.keyboard('{ArrowRight}');
    expect(document.activeElement).toBe(
      within(grid).getByRole('button', { name: /July 16, 2026/ }),
    );
    expect(onPickDate).not.toHaveBeenCalled();
    await user.keyboard('{Enter}');
    expect(onPickDate).toHaveBeenCalledExactlyOnceWith('2026-07-16');
    expect(onEscape).not.toHaveBeenCalled();
    await waitFor(() => {
      expect(screen.queryByRole('grid')).toBeNull();
      expect(document.activeElement).toBe(trigger);
    });
  });
});
