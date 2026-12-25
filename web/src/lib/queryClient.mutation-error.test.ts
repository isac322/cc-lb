import { afterEach, describe, expect, test, vi } from 'vitest';

vi.mock('sonner', () => ({
  toast: {
    error: vi.fn(),
    success: vi.fn(),
  },
}));

import { toast } from 'sonner';
import { ApiError } from './api';
import { queryClient } from './queryClient';

describe('queryClient mutation error handling', () => {
  afterEach(() => {
    vi.mocked(toast.error).mockReset();
  });

  test('suppresses the global toast for inline-error mutations', async () => {
    const mutation = queryClient.getMutationCache().build(queryClient, {
      mutationFn: async () => {
        throw new Error('inline failure');
      },
      meta: { inlineError: true },
    });

    await expect(mutation.execute(undefined)).rejects.toThrow('inline failure');
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('keeps the global toast for mutations without inline errors', async () => {
    const mutation = queryClient.getMutationCache().build(queryClient, {
      mutationFn: async () => {
        throw new Error('global failure');
      },
    });

    await expect(mutation.execute(undefined)).rejects.toThrow('global failure');
    expect(toast.error).toHaveBeenCalledWith('The change was not saved', {
      description: 'global failure',
    });
  });

  test.each([
    ['a bare code', { error: 'storage_error' }, undefined],
    [
      'a nested body',
      { error: { code: 'storage_error', message: 'The disk is full' } },
      'The disk is full',
    ],
  ])('says what failed first, with %s', async (_, body, description) => {
    const mutation = queryClient.getMutationCache().build(queryClient, {
      mutationFn: async () => {
        throw new ApiError(500, 'storage_error', body, 'storage_error');
      },
      meta: { failure: 'Plugin order was not changed' },
    });

    await expect(mutation.execute(undefined)).rejects.toThrow();

    expect(toast.error).toHaveBeenCalledWith('Plugin order was not changed', {
      description,
    });
  });
});
