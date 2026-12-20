import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { Upstream } from '../../lib/queries';
import * as queries from '../../lib/queries';
import { idleMutation } from '../../lib/test-utils/hook-results';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { InlineNameEditor } from './InlineNameEditor';

vi.mock('../../lib/queries', async () => {
  const actual = (await vi.importActual('../../lib/queries')) as typeof queries;
  return {
    ...actual,
    useUpdateUpstream: vi.fn(),
  };
});

const upstream: Upstream = {
  id: 'upstream-api-key',
  name: 'API Key Primary',
  kind: 'anthropic_api_key',
  enabled: true,
  spec_revision: 7,
  base_url: null,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
};

const mutate = vi.fn();

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(queries.useUpdateUpstream).mockImplementation(() =>
    idleMutation({ mutate }),
  );
});

afterEach(cleanup);

describe('InlineNameEditor commit boundary', () => {
  test('submits one rename when Enter is followed by blur', async () => {
    const user = createSdkUser();
    const { sdk: agent } = user;
    render(
      <>
        <InlineNameEditor upstream={upstream} />
        <button type="button">Next control</button>
      </>,
    );

    await user.click(screen.getByText(upstream.name));
    const input = screen.getByRole('textbox') as HTMLInputElement;
    expect(document.activeElement).toBe(input);
    const [editor] = await agent.query({ kind: 'input' });
    if (!editor) throw new Error('Expected the SDK name editor');
    await agent.act([
      { ref: editor.ref, action: 'setValue', args: ['Renamed upstream'] },
    ]);
    expect(input.value).toBe('Renamed upstream');
    await user.keyboard('{Enter}');
    await user.tab();
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Next control' }),
    );

    expect(mutate).toHaveBeenCalledTimes(1);
    expect(mutate).toHaveBeenCalledWith(
      {
        id: upstream.id,
        body: { name: 'Renamed upstream' },
        spec_revision: upstream.spec_revision,
      },
      expect.anything(),
    );
  });

  test('still saves a changed name on blur', async () => {
    const user = createSdkUser();
    render(
      <>
        <InlineNameEditor upstream={upstream} />
        <button type="button">Next control</button>
      </>,
    );

    await user.click(screen.getByText(upstream.name));
    const input = screen.getByRole('textbox');
    await user.clear(input);
    await user.type(input, 'Blurred rename');
    await user.tab();
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Next control' }),
    );

    expect(mutate).toHaveBeenCalledTimes(1);
    expect(mutate).toHaveBeenCalledWith(
      {
        id: upstream.id,
        body: { name: 'Blurred rename' },
        spec_revision: upstream.spec_revision,
      },
      expect.anything(),
    );
  });

  test('cancels an edited name with Escape without saving on blur', async () => {
    const user = createSdkUser();
    render(
      <>
        <InlineNameEditor upstream={upstream} />
        <button type="button">Next control</button>
      </>,
    );

    await user.click(screen.getByText(upstream.name));
    const input = screen.getByRole('textbox');
    await user.clear(input);
    await user.type(input, 'Do not save');
    await user.keyboard('{Escape}');
    await user.click(screen.getByRole('button', { name: 'Next control' }));
    expect(screen.queryByRole('textbox')).toBeNull();

    expect(mutate).not.toHaveBeenCalled();
    expect(screen.getByText(upstream.name)).toBeDefined();
  });

  test('keeps the page-title typography instead of boxed input chrome', async () => {
    const user = createSdkUser();
    render(<InlineNameEditor upstream={upstream} />);

    await user.click(screen.getByText(upstream.name));
    const input = screen.getByRole('textbox');

    expect(input.className).toContain('text-title-page');
    expect(input.className).toContain('border-dotted');
    expect(input.className).not.toContain('bg-input-bg');
    expect(input.className).not.toContain('h-9');
  });
});
