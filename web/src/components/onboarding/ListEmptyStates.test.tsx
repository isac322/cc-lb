// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
import { UpstreamsListEmpty } from './ListEmptyStates';

afterEach(() => {
  cleanup();
});

describe('UpstreamsListEmpty', () => {
  it('offers the add-upstream action', () => {
    const onCreate = vi.fn();

    render(<UpstreamsListEmpty onCreate={onCreate} />);

    const newUpstreamButton = screen.getByRole('button', {
      name: 'Add upstream',
    });
    expect(newUpstreamButton).toBeDefined();
    fireEvent.click(newUpstreamButton);
    expect(onCreate).toHaveBeenCalledOnce();
  });

  it('hands an SDK Create action to the same upstream setup flow', async () => {
    const sdk = createSdkTestAgent();
    const onCreate = vi.fn();
    render(<UpstreamsListEmpty onCreate={onCreate} />);

    const [create] = await sdk.query({ kind: 'button', text: 'Add upstream' });
    await sdk.act([{ ref: create!.ref, action: 'press' }]);
    expect(onCreate).toHaveBeenCalledOnce();
  });
});
