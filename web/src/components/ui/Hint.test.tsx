import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createSdkUser, focusSdk } from '../../lib/test-utils/ui-sdk';
import { Hint } from './primitives';

function hover(trigger: HTMLElement) {
  fireEvent.pointerEnter(trigger, { pointerType: 'mouse' });
  fireEvent.mouseEnter(trigger);
  fireEvent.mouseMove(trigger);
}

describe('Hint', () => {
  beforeEach(() => vi.useFakeTimers());

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it('keeps the pressed button mounted when focus opens the hint', async () => {
    vi.useRealTimers();
    const onClick = vi.fn();
    const user = createSdkUser();
    const { sdk: agent } = user;
    render(
      <Hint label="Tooltip Content">
        <button type="button" onClick={onClick}>
          Run action
        </button>
      </Hint>,
    );

    const trigger = screen.getByRole('button', { name: 'Run action' });
    await user.pointer({ target: trigger, keys: '[MouseLeft>]' });

    expect(screen.getByText('Tooltip Content')).toBeDefined();
    expect(screen.getByRole('button', { name: 'Run action' })).toBe(trigger);
    expect(document.activeElement).toBe(trigger);
    const hints = await agent.query({ kind: 'tooltip', text: 'Run action' });
    expect(hints).toEqual([
      expect.objectContaining({ component: 'tooltip', open: true }),
    ]);
    const [hint] = hints;

    await user.pointer({ target: trigger, keys: '[/MouseLeft]' });
    expect(onClick).toHaveBeenCalledOnce();
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('tooltip')).toBeNull());
    expect(document.activeElement).toBe(trigger);

    await agent.act([{ ref: hint!.ref, action: 'setOpen', args: [true] }]);
    const tooltip = screen.getByRole('tooltip');
    expect(trigger.getAttribute('aria-describedby')).toBe(tooltip.id);
    expect(tooltip.textContent).toBe('Tooltip Content');
    expect(document.activeElement).toBe(trigger);
    await agent.act([{ ref: hint!.ref, action: 'setOpen', args: [false] }]);
    await waitFor(() => expect(screen.queryByRole('tooltip')).toBeNull());
    expect(onClick).toHaveBeenCalledOnce();
  });

  it.each([
    {
      described: false,
      closedDescription: '',
      openDescription: 'Tooltip Content',
    },
    {
      described: true,
      closedDescription: 'Existing instructions.',
      openDescription: 'Existing instructions.',
    },
  ])(
    'describes the open hint without overriding a child description (provided=$described)',
    ({ described, closedDescription, openDescription }) => {
      render(
        <>
          <span id="instructions">Existing instructions.</span>
          <Hint label="Tooltip Content">
            <button
              type="button"
              aria-describedby={described ? 'instructions' : undefined}
            >
              Show help
            </button>
          </Hint>
        </>,
      );

      const trigger = screen.getByRole('button', {
        name: 'Show help',
        description: closedDescription,
      });
      focusSdk(trigger);
      expect(screen.getByRole('tooltip').textContent).toBe('Tooltip Content');
      expect(
        screen.getByRole('button', {
          name: 'Show help',
          description: openDescription,
        }),
      ).toBe(trigger);

      fireEvent.keyDown(document, { key: 'Escape' });
      act(() => vi.advanceTimersByTime(1000));
      expect(
        screen.getByRole('button', {
          name: 'Show help',
          description: closedDescription,
        }),
      ).toBe(trigger);
    },
  );

  it('opens on activation without requiring the trigger to take focus', () => {
    render(
      <Hint label="Tooltip Content" openOnActivate>
        <button type="button">Show help</button>
      </Hint>,
    );

    const trigger = screen.getByRole('button', { name: 'Show help' });
    // A touch tap may activate the button without also focusing it.
    fireEvent.click(trigger);
    expect(screen.getByText('Tooltip Content')).toBeDefined();
    expect(screen.getByRole('button', { name: 'Show help' })).toBe(trigger);
    expect(document.activeElement).not.toBe(trigger);
  });

  it('mounts no popover until the full hover delay elapses', () => {
    const onPointerEnter = vi.fn();
    render(
      <Hint label={<span data-testid="hint-content">Tooltip Content</span>}>
        <button
          data-testid="hint-trigger"
          type="button"
          onPointerEnter={onPointerEnter}
        >
          Hover me
        </button>
      </Hint>,
    );

    const trigger = screen.getByTestId('hint-trigger');
    expect(screen.queryByTestId('hint-content')).toBeNull();
    hover(trigger);
    expect(onPointerEnter).toHaveBeenCalledOnce();

    act(() => vi.advanceTimersByTime(199));
    expect(screen.queryByTestId('hint-content')).toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(screen.getByTestId('hint-content')).toBeDefined();
    expect(screen.getByTestId('hint-trigger')).toBe(trigger);
    expect(document.activeElement).not.toBe(trigger);
  });

  it('keeps the first keyboard activation focused and Escape leaves focus on the trigger', () => {
    render(
      <Hint label={<span data-testid="hint-content">Tooltip Content</span>}>
        <button data-testid="hint-trigger" type="button">
          Focus me
        </button>
      </Hint>,
    );

    focusSdk(screen.getByTestId('hint-trigger'));
    expect(screen.getByTestId('hint-content')).toBeDefined();
    expect(document.activeElement).toBe(screen.getByTestId('hint-trigger'));

    fireEvent.keyDown(document, { key: 'Escape' });
    act(() => vi.advanceTimersByTime(1000));
    expect(screen.queryByTestId('hint-content')).toBeNull();
    expect(document.activeElement).toBe(screen.getByTestId('hint-trigger'));
  });

  it.each(['{Enter}', ' '])(
    'preserves first keyboard activation with openOnFocus=false using %s',
    async (key) => {
      vi.useRealTimers();
      const user = createSdkUser();
      render(
        <Hint
          openOnFocus={false}
          label={<span data-testid="hint-content">Tooltip Content</span>}
        >
          <button type="button" data-testid="hint-trigger">
            Show breakdown
          </button>
        </Hint>,
      );

      await user.tab();
      expect(document.activeElement).toBe(screen.getByTestId('hint-trigger'));
      expect(screen.queryByTestId('hint-content')).toBeNull();
      await user.keyboard(key);
      expect(screen.getByTestId('hint-content')).toBeDefined();
      expect(document.activeElement).toBe(screen.getByTestId('hint-trigger'));

      await user.keyboard('{Escape}');
      await waitFor(() =>
        expect(screen.queryByTestId('hint-content')).toBeNull(),
      );
      expect(document.activeElement).toBe(screen.getByTestId('hint-trigger'));
    },
  );

  it.each([true, false])(
    'keeps the focused trigger focused through hover and Escape with openOnFocus=%s',
    (openOnFocus) => {
      render(
        <Hint
          openOnFocus={openOnFocus}
          label={<span data-testid="hint-content">Tooltip Content</span>}
        >
          <button type="button" data-testid="hint-trigger">
            Show breakdown
          </button>
        </Hint>,
      );

      const trigger = screen.getByTestId('hint-trigger');
      focusSdk(trigger);
      if (!openOnFocus) expect(screen.queryByTestId('hint-content')).toBeNull();
      hover(trigger);
      act(() => vi.advanceTimersByTime(200));
      expect(screen.getByTestId('hint-content')).toBeDefined();
      expect(document.activeElement).toBe(screen.getByTestId('hint-trigger'));

      fireEvent.keyDown(document, { key: 'Escape' });
      act(() => vi.advanceTimersByTime(1000));
      expect(screen.queryByTestId('hint-content')).toBeNull();
      expect(document.activeElement).toBe(screen.getByTestId('hint-trigger'));
    },
  );

  it.each([true, false])(
    'hovering an unfocused hint preserves the other focused control with openOnFocus=%s',
    (openOnFocus) => {
      render(
        <>
          <button type="button" data-testid="other-control">
            Other control
          </button>
          <Hint
            openOnFocus={openOnFocus}
            label={<span data-testid="hint-content">Tooltip Content</span>}
          >
            <button type="button" data-testid="hint-trigger">
              Show breakdown
            </button>
          </Hint>
        </>,
      );

      const other = screen.getByTestId('other-control');
      focusSdk(other);
      hover(screen.getByTestId('hint-trigger'));
      act(() => vi.advanceTimersByTime(200));
      expect(screen.getByTestId('hint-content')).toBeDefined();
      expect(document.activeElement).toBe(other);
      fireEvent.keyDown(document, { key: 'Escape' });
      act(() => vi.advanceTimersByTime(1000));
      expect(screen.queryByTestId('hint-content')).toBeNull();
      expect(document.activeElement).toBe(other);
    },
  );

  it('does not steal focus moved elsewhere while hover is pending', () => {
    render(
      <>
        <button type="button" data-testid="other-control">
          Other control
        </button>
        <Hint
          openOnFocus={false}
          label={<span data-testid="hint-content">Tooltip Content</span>}
        >
          <button type="button" data-testid="hint-trigger">
            Show breakdown
          </button>
        </Hint>
      </>,
    );

    const trigger = screen.getByTestId('hint-trigger');
    focusSdk(trigger);
    hover(trigger);
    act(() => vi.advanceTimersByTime(100));
    const other = screen.getByTestId('other-control');
    focusSdk(other);
    act(() => vi.advanceTimersByTime(100));
    // The pending hint must not open after focus leaves the trigger.
    expect(screen.queryByTestId('hint-content')).toBeNull();
    expect(document.activeElement).toBe(other);
    // Hovering again opens the hint without pulling focus back.
    hover(trigger);
    act(() => vi.advanceTimersByTime(200));
    expect(screen.getByTestId('hint-content')).toBeDefined();
    expect(document.activeElement).toBe(other);
    fireEvent.keyDown(document, { key: 'Escape' });
    act(() => vi.advanceTimersByTime(1000));
    expect(screen.queryByTestId('hint-content')).toBeNull();
    expect(document.activeElement).toBe(other);
  });

  it.each([true, false])(
    'preserves openOnFocus=%s after closing a hovered hint',
    (openOnFocus) => {
      render(
        <Hint
          openOnFocus={openOnFocus}
          label={<span data-testid="hint-content">Tooltip Content</span>}
        >
          <button type="button" data-testid="hint-trigger">
            Hover me
          </button>
        </Hint>,
      );

      hover(screen.getByTestId('hint-trigger'));
      act(() => vi.advanceTimersByTime(200));
      expect(screen.getByTestId('hint-content')).toBeDefined();
      fireEvent.keyDown(document, { key: 'Escape' });
      act(() => vi.advanceTimersByTime(1000));
      expect(screen.queryByTestId('hint-content')).toBeNull();

      focusSdk(screen.getByTestId('hint-trigger'));
      expect(screen.queryByTestId('hint-content') !== null).toBe(openOnFocus);
    },
  );

  it('keeps a plain-text trigger in place when hovered', () => {
    render(<Hint label="Tooltip Content">Hover me</Hint>);
    const trigger = screen.getByText('Hover me');

    hover(trigger);
    act(() => vi.advanceTimersByTime(200));

    expect(screen.getByText('Tooltip Content')).toBeDefined();
    expect(screen.getByText('Hover me')).toBe(trigger);
  });

  it('leaves a press on plain text to the row and puts the hint away', () => {
    const onRowClick = vi.fn();
    render(
      <div onClick={onRowClick}>
        <Hint label="Tooltip Content">Hover me</Hint>
      </div>,
    );
    const text = screen.getByText('Hover me');
    hover(text);
    act(() => vi.advanceTimersByTime(200));
    expect(screen.getByText('Tooltip Content')).toBeDefined();
    fireEvent.pointerDown(text);
    fireEvent.click(text);
    act(() => vi.advanceTimersByTime(1000));
    expect(screen.queryByText('Tooltip Content')).toBeNull();
    expect(onRowClick).toHaveBeenCalledOnce();
  });

  it('keeps focus and the same trigger when its label changes or disappears', () => {
    const button = <button type="button">Show help</button>;
    const { rerender } = render(<Hint label="First label">{button}</Hint>);

    const trigger = screen.getByRole('button', { name: 'Show help' });
    focusSdk(trigger);
    expect(screen.getByRole('tooltip').textContent).toBe('First label');

    rerender(<Hint label="New label">{button}</Hint>);
    expect(screen.getByRole('tooltip').textContent).toBe('New label');

    rerender(<Hint label="">{button}</Hint>);
    expect(screen.queryByRole('tooltip')).toBeNull();
    expect(screen.getByRole('button', { name: 'Show help' })).toBe(trigger);
    expect(document.activeElement).toBe(trigger);
  });

  it('lets clicks bubble when no label is provided', () => {
    const onChildClick = vi.fn();
    const onParentClick = vi.fn();
    render(
      <div onClick={onParentClick}>
        <Hint label="">
          <button type="button" onClick={onChildClick}>
            Click me
          </button>
        </Hint>
      </div>,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Click me' }));
    expect(onChildClick).toHaveBeenCalledOnce();
    expect(onParentClick).toHaveBeenCalledOnce();
  });
  it('can preserve click bubbling when requested', () => {
    const onChildClick = vi.fn();
    const onParentClick = vi.fn();
    render(
      <div onClick={onParentClick}>
        <Hint label="Tooltip Content" stopClickPropagation={false}>
          <button type="button" onClick={onChildClick}>
            Click me
          </button>
        </Hint>
      </div>,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Click me' }));
    expect(onChildClick).toHaveBeenCalledOnce();
    expect(onParentClick).toHaveBeenCalledOnce();
  });

  it('preserves child click handling without bubbling', () => {
    const onChildClick = vi.fn();
    const onParentClick = vi.fn();
    render(
      <div onClick={onParentClick}>
        <Hint label="Tooltip Content">
          <button type="button" onClick={onChildClick}>
            Click me
          </button>
        </Hint>
      </div>,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Click me' }));
    expect(onChildClick).toHaveBeenCalledOnce();
    expect(onParentClick).not.toHaveBeenCalled();
  });
});
