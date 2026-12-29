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

  it('is empty while the server names no address', () => {
    expect(resolveDefaultProxyOrigin()).toBe('');
    expect(resolveDefaultProxyOrigin(null)).toBe('');
    expect(resolveDefaultProxyOrigin('   ')).toBe('');
  });

  it('normalizes the address the server names', () => {
    expect(resolveDefaultProxyOrigin('  https://proxy.example.com///  ')).toBe(
      'https://proxy.example.com',
    );
  });
});
