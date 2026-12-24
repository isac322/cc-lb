import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { copyText } from './copyText';

const execCommand = vi.fn<(command: string) => boolean>();

beforeEach(() => {
  // Plain http: no async clipboard.
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: undefined,
  });
  Object.defineProperty(document, 'execCommand', {
    configurable: true,
    value: execCommand,
  });
});

afterEach(() => {
  document.body.replaceChildren();
  Reflect.deleteProperty(navigator, 'clipboard');
  Reflect.deleteProperty(document, 'execCommand');
  execCommand.mockReset();
});

test('without a clipboard it copies a selection inside the open dialog', async () => {
  document.body.innerHTML =
    '<div role="dialog" aria-modal="true"><button>Copy</button></div>';
  const dialog = document.querySelector('[role=dialog]')!;
  const button = document.querySelector('button')!;
  button.focus();
  let copied: string | undefined;
  execCommand.mockImplementation(() => {
    const area = document.activeElement as HTMLTextAreaElement;
    expect(dialog.contains(area)).toBe(true);
    copied = area.value.slice(area.selectionStart, area.selectionEnd);
    return true;
  });

  expect(await copyText('line 1\nline 2')).toBe(true);
  expect(copied).toBe('line 1\nline 2');
  expect(document.querySelector('textarea')).toBeNull();
  expect(document.activeElement).toBe(button);
});

test('a refused clipboard falls back, and a refused copy is reported', async () => {
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: { writeText: vi.fn().mockRejectedValue(new Error('blocked')) },
  });
  execCommand.mockReturnValueOnce(true).mockImplementationOnce(() => {
    throw new Error('refused');
  });
  expect(await copyText('a')).toBe(true);
  expect(await copyText('a')).toBe(false);
});
