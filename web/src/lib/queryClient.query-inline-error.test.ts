// @vitest-environment jsdom
// D-UX1 / R2-6: a query that renders its own error surface sets
// `meta.inlineError`, and the global QueryCache must not toast it too.

import { afterEach, describe, expect, onTestFinished, test, vi } from 'vitest';

vi.mock('sonner', () => ({
  toast: {
    error: vi.fn(),
    success: vi.fn(),
    dismiss: vi.fn(),
  },
}));

import { type Action, toast } from 'sonner';
import { ApiError } from './api';
import { queryClient } from './queryClient';

describe('queryClient query error handling (D-UX1)', () => {
  afterEach(() => {
    queryClient.clear();
    vi.mocked(toast.error).mockReset();
    vi.mocked(toast.dismiss).mockReset();
  });

  test('suppresses the global toast for inline-error queries', async () => {
    await expect(
      queryClient.fetchQuery({
        queryKey: ['inline-error-query'],
        retry: false,
        meta: { inlineError: true },
        queryFn: async () => {
          throw new Error('usage load failed');
        },
      }),
    ).rejects.toThrow('usage load failed');
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('leaves permission denial to the page without an error toast', async () => {
    for (const code of ['forbidden', 'authz_denied']) {
      await expect(
        queryClient.fetchQuery({
          queryKey: ['permission-state', code],
          queryFn: () =>
            Promise.reject(new ApiError(403, code, null, 'Permission denied')),
        }),
      ).rejects.toThrow('Permission denied');
    }
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('names a failed background read once, with Retry, until it works again', async () => {
    let failing = true;
    const read = () =>
      queryClient.fetchQuery({
        queryKey: ['global-error-query'],
        retry: false,
        staleTime: 0,
        meta: { what: 'the model list' },
        queryFn: async () => {
          if (failing) throw new Error('boom from the server');
          return 'ok';
        },
      });

    await expect(read()).rejects.toThrow('boom from the server');
    // A poll that keeps failing is not announced again.
    await expect(read()).rejects.toThrow('boom from the server');
    expect(toast.error).toHaveBeenCalledExactlyOnceWith(
      'Could not load the model list',
      expect.objectContaining({
        // Nothing old is on screen yet.
        description: undefined,
        action: expect.objectContaining({ label: 'Retry' }),
      }),
    );

    failing = false;
    await read();
    expect(toast.dismiss).toHaveBeenCalledOnce();

    failing = true;
    await expect(read()).rejects.toThrow('boom from the server');
    expect(toast.error).toHaveBeenLastCalledWith(
      'Could not refresh the model list',
      expect.objectContaining({
        description: 'What you see may be old or incomplete.',
      }),
    );
    failing = false;
    await read();

    failing = true;
    queryClient.removeQueries({ queryKey: ['global-error-query'] });
    await expect(read()).rejects.toThrow('boom from the server');
    expect(toast.error).toHaveBeenCalledTimes(3);
  });

  test('Retry on the notification reads again', async () => {
    let calls = 0;
    await expect(
      queryClient.fetchQuery({
        queryKey: ['retry-query'],
        retry: false,
        queryFn: async () => {
          calls += 1;
          if (calls === 1) throw new Error('first read failed');
          return 'fresh';
        },
      }),
    ).rejects.toThrow('first read failed');

    // The action is typed as a node or a button; `reportReadFailure` sends one.
    const action = vi.mocked(toast.error).mock.calls[0]?.[1]?.action as Action;
    action.onClick({} as Parameters<Action['onClick']>[0]);
    await vi.waitFor(() =>
      expect(queryClient.getQueryData(['retry-query'])).toBe('fresh'),
    );
  });

  test('stays silent where the page shows the failed read itself', async () => {
    window.history.replaceState(null, '', '/principals');
    onTestFinished(() => window.history.replaceState(null, '', '/'));
    await expect(
      queryClient.fetchQuery({
        queryKey: ['principals'],
        retry: false,
        queryFn: () => Promise.reject(new Error('principals failed')),
      }),
    ).rejects.toThrow('principals failed');
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('tells a failed refresh of figures the page keeps showing', async () => {
    window.history.replaceState(null, '', '/providers/openai');
    onTestFinished(() => window.history.replaceState(null, '', '/'));
    let failing = false;
    const read = () =>
      queryClient.fetchQuery({
        queryKey: ['summary', 'openai'],
        retry: false,
        staleTime: 0,
        queryFn: async () => {
          if (failing) throw new Error('down');
          return 'figures';
        },
      });
    await read();
    failing = true;
    await expect(read()).rejects.toThrow('down');
    expect(toast.error).toHaveBeenCalledExactlyOnceWith(
      expect.stringContaining('traffic totals'),
      expect.objectContaining({
        description: 'What you see may be old or incomplete.',
      }),
    );
  });

  test('waits with the notification while a dialog stands in its place', async () => {
    const dialog = document.createElement('div');
    dialog.setAttribute('aria-modal', 'true');
    dialog.getBoundingClientRect = () =>
      new DOMRect(0, 0, window.innerWidth, window.innerHeight);
    document.body.append(dialog);
    onTestFinished(() => dialog.remove());
    await expect(
      queryClient.fetchQuery({
        queryKey: ['behind-a-dialog'],
        retry: false,
        queryFn: () => Promise.reject(new Error('down')),
      }),
    ).rejects.toThrow('down');
    expect(toast.error).not.toHaveBeenCalled();
    dialog.remove();
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalledOnce());
  });

  test('on a phone it makes way for any dialog, also one that opens later', async () => {
    vi.stubGlobal('innerWidth', 390);
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });
    await expect(
      queryClient.fetchQuery({
        queryKey: ['before-a-dialog'],
        meta: { what: 'something' },
        retry: false,
        queryFn: () => Promise.reject(new Error('down')),
      }),
    ).rejects.toThrow('down');
    expect(toast.error).toHaveBeenCalledOnce();
    const dialog = document.createElement('div');
    dialog.setAttribute('aria-modal', 'true');
    document.body.append(dialog);
    onTestFinished(() => dialog.remove());
    await vi.waitFor(() => expect(toast.dismiss).toHaveBeenCalledOnce());
    dialog.remove();
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalledTimes(2));
  });
});
