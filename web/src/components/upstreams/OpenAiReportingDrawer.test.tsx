import { cleanup, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import { renderRouted } from '../../lib/test-utils/routed';
import { OpenAiReportingDrawer } from './OpenAiReportingDrawer';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function open() {
  const fetchMock = vi.fn(
    async (_url: RequestInfo | URL, _init?: RequestInit) =>
      new Response('{}', { headers: { 'Content-Type': 'application/json' } }),
  );
  vi.stubGlobal('fetch', fetchMock);
  renderRouted(
    <OpenAiReportingDrawer
      open
      onOpenChange={() => {}}
      initialOrgId="org-1"
      initialProjectId={null}
      canBindScope
      isWif={false}
    />,
  );
  return fetchMock;
}

test('Enter saves the key', async () => {
  const fetchMock = open();
  await userEvent.type(
    screen.getByLabelText('OpenAI admin API key'),
    'sk-admin-1{Enter}',
  );
  await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1));
  expect(String(fetchMock.mock.calls[0]?.[0])).toContain('org-1');
});

test('an empty key is told at its field, which takes focus', async () => {
  const fetchMock = open();
  await userEvent.click(
    screen.getByRole('button', { name: 'Save reporting key' }),
  );
  const field = screen.getByLabelText('OpenAI admin API key');
  expect(document.activeElement).toBe(field);
  expect(field.getAttribute('aria-invalid')).toBe('true');
  expect(fetchMock).not.toHaveBeenCalled();
});
