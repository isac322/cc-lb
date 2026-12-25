import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { observe } from '@ui-sdk/core/observe';
import { checkPattern } from '@ui-sdk/core/testing';
import { useState } from 'react';
import { afterEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import {
  Button,
  ConfirmDialog,
  IconButton,
  Modal,
  Section,
  SegmentedControl,
  Skeleton,
} from './primitives';

afterEach(cleanup);

function renderSkeleton(className?: string, as?: 'div' | 'span') {
  const { container } = render(<Skeleton as={as} className={className} />);
  return container.firstElementChild as HTMLElement;
}

describe('SegmentedControl', () => {
  it('keeps keyboard, agent, and accessible selection in sync', async () => {
    function Ranges() {
      const [value, setValue] = useState(6);
      return (
        <>
          <SegmentedControl
            ariaLabel="Chart range"
            options={[
              { value: 1, label: '1 hour' },
              { value: 6, label: '6 hours' },
              { value: 24, label: '24 hours' },
            ]}
            value={value}
            onChange={setValue}
          />
          <button type="button">Next control</button>
        </>
      );
    }

    const user = createSdkUser();
    const changes = vi.fn();
    onTestFinished(
      observe((change) => {
        if (change.component === 'radio' && change.key === 'value') {
          changes(change.ref, change.previous, change.value, change.source);
        }
      }),
    );
    render(<Ranges />);
    const group = screen.getByRole('radiogroup', { name: 'Chart range' });
    const checked = () => screen.getByRole('radio', { checked: true });

    await checkPattern(group, 'radio-group');
    expect(checked()).toBe(screen.getByRole('radio', { name: '6 hours' }));
    await user.keyboard('{Home}');
    expect(checked()).toBe(screen.getByRole('radio', { name: '1 hour' }));
    expect(document.activeElement).toBe(checked());
    await user.keyboard('{End}');
    expect(checked()).toBe(screen.getByRole('radio', { name: '24 hours' }));
    expect(document.activeElement).toBe(checked());

    const [range] = await user.sdk.query({
      kind: 'radio',
      text: 'Chart range',
    });
    expect(range).toMatchObject({ value: '24' });
    expect(changes).toHaveBeenCalledWith(range!.ref, '1', '24', 'keyboard');
    await user.sdk.act([{ ref: range!.ref, action: 'setValue', args: ['6'] }]);
    const selected = screen.getByRole('radio', { name: '6 hours' });
    const last = screen.getByRole('radio', { name: '24 hours' });
    expect(checked()).toBe(selected);
    expect(document.activeElement).toBe(last);
    expect(last.tabIndex).toBe(0);
    expect(changes).toHaveBeenLastCalledWith(range!.ref, '24', '6', 'agent');

    await user.tab();
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Next control' }),
    );
    await user.tab({ shift: true });
    expect(document.activeElement).toBe(selected);
    expect(selected.tabIndex).toBe(0);
    expect(last.tabIndex).toBe(-1);
  });
});

describe('Skeleton element semantics', () => {
  it('renders an aria-hidden div by default', () => {
    const skeleton = renderSkeleton();

    expect(skeleton.tagName).toBe('DIV');
    expect(skeleton.getAttribute('aria-hidden')).toBe('true');
  });

  it('renders an aria-hidden span when requested', () => {
    const skeleton = renderSkeleton(undefined, 'span');

    expect(skeleton.tagName).toBe('SPAN');
    expect(skeleton.getAttribute('aria-hidden')).toBe('true');
  });
});

describe('Subtitle slot semantics', () => {
  it('keeps block Section subtitles in a block-safe slot', () => {
    const { container } = render(
      <Section
        title="Section title"
        subtitle={<div data-testid="section-subtitle-content">Details</div>}
      >
        <div>Body</div>
      </Section>,
    );

    const subtitle = container.querySelector('[data-slot="section-subtitle"]');
    expect(subtitle?.tagName).toBe('DIV');
    expect(
      subtitle?.querySelector('[data-testid="section-subtitle-content"]'),
    ).not.toBeNull();
    expect(container.querySelector('p')).toBeNull();
  });
});

describe('Skeleton dimensions', () => {
  it('uses the default height and width without custom dimensions', () => {
    expect(renderSkeleton().className).toBe('skeleton h-4 w-full');
  });

  it('keeps the default height with a custom width', () => {
    expect(renderSkeleton('w-32').className).toBe('skeleton h-4 w-32');
  });

  it('keeps the default width with a custom height', () => {
    expect(renderSkeleton('h-2').className).toBe('skeleton w-full h-2');
  });

  it('omits both defaults with custom height and width', () => {
    expect(renderSkeleton('h-2 w-2').className).toBe('skeleton h-2 w-2');
  });

  it('recognizes arbitrary height and width classes', () => {
    expect(renderSkeleton('h-[2.5rem] w-[calc(100%-1rem)]').className).toBe(
      'skeleton h-[2.5rem] w-[calc(100%-1rem)]',
    );
  });

  it('uses a size class instead of both defaults', () => {
    expect(renderSkeleton('size-8').className).toBe('skeleton size-8');
  });

  it('keeps base defaults for responsive-only dimensions', () => {
    expect(renderSkeleton('sm:h-8 md:w-32 lg:size-12').className).toBe(
      'skeleton h-4 w-full sm:h-8 md:w-32 lg:size-12',
    );
  });
});

describe('Button loading state', () => {
  it('keeps focus, ignores presses, and replaces its leading icon with a spinner', () => {
    const onClick = vi.fn();
    const onSubmit = vi.fn((event) => event.preventDefault());
    const form = (loading: boolean) => (
      <form onSubmit={onSubmit}>
        <Button
          type="submit"
          onClick={onClick}
          iconLeft={<span data-testid="button-leading-icon">Icon</span>}
          loading={loading}
        >
          Save changes
        </Button>
      </form>
    );
    const { rerender } = render(form(false));
    const button = screen.getByRole('button', { name: /Save changes/ });
    button.focus();
    rerender(form(true));
    expect(document.activeElement).toBe(button);
    fireEvent.click(button);
    expect(onClick).not.toHaveBeenCalled();
    expect(onSubmit).not.toHaveBeenCalled();
    expect(button.hasAttribute('disabled')).toBe(false);
    expect(button.getAttribute('aria-disabled')).toBe('true');
    expect(button.getAttribute('aria-busy')).toBe('true');
    expect(button.querySelector('svg.animate-spin')).not.toBeNull();
    expect(screen.getByText('Save changes')).toBeDefined();
    expect(screen.queryByTestId('button-leading-icon')).toBeNull();
  });
});

describe('IconButton', () => {
  it('shows its name on hover and puts it away when pressed', async () => {
    const user = createSdkUser();
    const onClick = vi.fn();
    render(
      <IconButton label="Refresh audit" onClick={onClick}>
        <svg />
      </IconButton>,
    );
    const button = screen.getByRole('button', { name: 'Refresh audit' });
    await user.hover(button);
    expect((await screen.findByRole('tooltip')).textContent).toBe(
      'Refresh audit',
    );
    expect(button.hasAttribute('aria-describedby')).toBe(false);
    await user.click(button);
    expect(onClick).toHaveBeenCalledOnce();
    await waitFor(() => expect(screen.queryByRole('tooltip')).toBeNull());
  });
});

describe('Modal dismissal state', () => {
  it('prevents close requests and disables the close control', () => {
    const onOpenChange = vi.fn();
    render(
      <Modal
        open
        onOpenChange={onOpenChange}
        preventDismiss
        title="Pending modal"
      >
        Modal body
      </Modal>,
    );

    const closeButton = screen.getByRole('button', { name: 'Close dialog' });
    expect(closeButton.hasAttribute('disabled')).toBe(true);

    fireEvent.click(closeButton);
    fireEvent.keyDown(screen.getByRole('dialog'), {
      key: 'Escape',
      code: 'Escape',
    });

    expect(onOpenChange).not.toHaveBeenCalled();
  });
});

describe('ConfirmDialog pending state', () => {
  it('disables actions, marks confirmation busy, and ignores dismissal requests', () => {
    const onConfirm = vi.fn();
    const onOpenChange = vi.fn();
    render(
      <ConfirmDialog
        open
        onOpenChange={onOpenChange}
        onConfirm={onConfirm}
        pending
        title="Delete item?"
        confirmLabel="Delete"
      />,
    );

    const cancelButton = screen.getByRole('button', { name: 'Cancel' });
    const confirmButton = screen.getByRole('button', { name: 'Delete' });
    expect(cancelButton.hasAttribute('disabled')).toBe(true);
    expect(confirmButton.getAttribute('aria-disabled')).toBe('true');
    expect(confirmButton.getAttribute('aria-busy')).toBe('true');
    expect(confirmButton.querySelector('svg.animate-spin')).not.toBeNull();

    fireEvent.click(cancelButton);
    fireEvent.click(confirmButton);
    fireEvent.keyDown(screen.getByRole('alertdialog'), {
      key: 'Escape',
      code: 'Escape',
    });

    expect(onConfirm).not.toHaveBeenCalled();
    expect(onOpenChange).not.toHaveBeenCalled();
  });

  it('can confirm without synchronously closing', () => {
    const onConfirm = vi.fn();
    const onOpenChange = vi.fn();
    render(
      <ConfirmDialog
        open
        closeOnConfirm={false}
        onOpenChange={onOpenChange}
        onConfirm={onConfirm}
        title="Apply change?"
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Confirm' }));

    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onOpenChange).not.toHaveBeenCalled();
  });
});

describe('ConfirmDialog initial focus', () => {
  it('focuses Cancel for a destructive confirm', async () => {
    render(
      <ConfirmDialog
        open
        destructive
        onOpenChange={() => {}}
        onConfirm={() => {}}
        title="Delete item?"
        confirmLabel="Delete"
      />,
    );
    const cancel = screen.getByRole('button', { name: 'Cancel' });
    await waitFor(() => expect(document.activeElement).toBe(cancel));
  });

  it('focuses the confirm button for a non-destructive confirm', async () => {
    render(
      <ConfirmDialog
        open
        onOpenChange={() => {}}
        onConfirm={() => {}}
        title="Apply change?"
        confirmLabel="Apply"
      />,
    );
    const confirm = screen.getByRole('button', { name: 'Apply' });
    await waitFor(() => expect(document.activeElement).toBe(confirm));
  });
});
