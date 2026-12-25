import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Inspector, InspectorSteps } from '../Inspector';

function Panel({
  itemId,
  onClose = () => {},
  onStep = () => {},
}: {
  itemId: string | null;
  onClose?: () => void;
  onStep?: (direction: 1 | -1) => void;
}) {
  return (
    // Console access keeps its list inside a focusable tab panel.
    <div role="tabpanel" tabIndex={0}>
      <Inspector
        open={itemId !== null}
        itemId={itemId}
        title={`Item ${itemId}`}
        ariaLabel="Item details"
        onClose={onClose}
        onStep={onStep}
        content={
          <InspectorSteps
            noun="item"
            onStep={onStep}
            canStep={{ previous: false, next: true }}
          />
        }
      >
        <button type="button">Row a</button>
        <button type="button">Row b</button>
      </Inspector>
    </div>
  );
}

const title = (name: string) => screen.getByRole('heading', { name });

beforeEach(() => {
  // Room for the panel beside the list; jsdom measures nothing.
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(
    new DOMRect(0, 0, 1400, 0),
  );
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it('moves focus to the title for every row that is opened', () => {
  const { rerender } = render(<Panel itemId="a" />);
  expect(document.activeElement).toBe(title('Item a'));
  screen.getByRole('button', { name: 'Row b' }).focus();
  rerender(<Panel itemId="b" />);
  expect(document.activeElement).toBe(title('Item b'));
});

it('leaves focus on a step button while stepping', () => {
  const { rerender } = render(<Panel itemId="a" />);
  const next = screen.getByRole('button', { name: 'Next item (Down)' });
  next.focus();
  rerender(<Panel itemId="b" />);
  expect(document.activeElement).toBe(
    screen.getByRole('button', { name: 'Next item (Down)' }),
  );
});

it('closes the docked panel by Escape from the list too', () => {
  const onClose = vi.fn();
  render(<Panel itemId="a" onClose={onClose} />);
  const row = screen.getByRole('button', { name: 'Row b' });
  row.focus();
  fireEvent.keyDown(row, { key: 'Escape' });
  expect(onClose).toHaveBeenCalledOnce();
});

it('steps with the arrow keys from the title and from the step buttons', () => {
  const onStep = vi.fn();
  render(<Panel itemId="a" onStep={onStep} />);
  fireEvent.keyDown(title('Item a'), { key: 'ArrowDown' });
  expect(onStep).toHaveBeenLastCalledWith(1);
  const previous = screen.getByRole('button', { name: 'Previous item (Up)' });
  fireEvent.keyDown(previous, { key: 'ArrowUp' });
  expect(onStep).toHaveBeenLastCalledWith(-1);
  // Up is over, but the button keeps focus for the keys.
  onStep.mockClear();
  fireEvent.click(previous);
  expect(onStep).not.toHaveBeenCalled();
  expect(previous.hasAttribute('disabled')).toBe(false);
});
