import { describe, expect, it } from 'vitest';
import { normalizeOrigin, resolveDefaultProxyOrigin } from './proxyOrigin';

describe('resolveDefaultProxyOrigin', () => {
  it('normalizes trailing slashes and whitespace', () => {
    expect(normalizeOrigin('  https://proxy.example.com///  ')).toBe(
      'https://proxy.example.com',
    );
    expect(normalizeOrigin('   ')).toBe('');
    expect(normalizeOrigin(null)).toBe('');
  });

  it('defaults to window.location.origin when serverDefault is unset or blank', () => {
    expect(resolveDefaultProxyOrigin()).toBe(window.location.origin);
    expect(resolveDefaultProxyOrigin(null)).toBe(window.location.origin);
    expect(resolveDefaultProxyOrigin('   ')).toBe(window.location.origin);
  });

  it('prefers normalized serverDefault over window.location.origin', () => {
    expect(resolveDefaultProxyOrigin('  https://proxy.example.com///  ')).toBe(
      'https://proxy.example.com',
    );
  });
});
