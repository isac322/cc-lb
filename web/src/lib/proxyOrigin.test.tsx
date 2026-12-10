import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { useProxyOrigin } from './proxyOrigin';

const STORAGE_KEY = 'cclb.proxyOriginOverride.v1';

describe('useProxyOrigin', () => {
  beforeEach(() => {
    window.localStorage.removeItem(STORAGE_KEY);
  });

  afterEach(() => {
    window.localStorage.removeItem(STORAGE_KEY);
  });

  it('defaults to window.location.origin when no override is saved', () => {
    const { result } = renderHook(() => useProxyOrigin());
    expect(result.current.proxyOriginOverride).toBe('');
    expect(result.current.defaultProxyOrigin).toBe(window.location.origin);
  });

  it('persists trimmed origins without trailing slashes and syncs across hooks', () => {
    const first = renderHook(() => useProxyOrigin());
    const second = renderHook(() => useProxyOrigin());

    act(() => {
      first.result.current.setProxyOriginOverride(
        '  https://proxy.example.com///  ',
      );
    });

    expect(window.localStorage.getItem(STORAGE_KEY)).toBe(
      'https://proxy.example.com',
    );
    expect(first.result.current.proxyOriginOverride).toBe(
      'https://proxy.example.com',
    );
    expect(first.result.current.defaultProxyOrigin).toBe(
      'https://proxy.example.com',
    );
    expect(second.result.current.defaultProxyOrigin).toBe(
      'https://proxy.example.com',
    );
  });

  it('clears storage and falls back to browser origin when reset to blank', () => {
    const { result } = renderHook(() => useProxyOrigin());

    act(() => {
      result.current.setProxyOriginOverride('http://127.0.0.1:8080');
    });
    expect(result.current.defaultProxyOrigin).toBe('http://127.0.0.1:8080');

    act(() => {
      result.current.setProxyOriginOverride('   ');
    });

    expect(window.localStorage.getItem(STORAGE_KEY)).toBeNull();
    expect(result.current.proxyOriginOverride).toBe('');
    expect(result.current.defaultProxyOrigin).toBe(window.location.origin);
  });

  it('uses normalized serverDefault as fallback when no browser override exists and lets browser override take precedence', () => {
    const { result } = renderHook(() =>
      useProxyOrigin('  https://proxy.example.com///  '),
    );

    expect(result.current.proxyOriginOverride).toBe('');
    expect(result.current.serverDefaultProxyOrigin).toBe(
      'https://proxy.example.com',
    );
    expect(result.current.fallbackProxyOrigin).toBe(
      'https://proxy.example.com',
    );
    expect(result.current.defaultProxyOrigin).toBe('https://proxy.example.com');

    act(() => {
      result.current.setProxyOriginOverride('http://127.0.0.1:8080/');
    });
    expect(result.current.defaultProxyOrigin).toBe('http://127.0.0.1:8080');

    act(() => {
      result.current.setProxyOriginOverride('  ');
    });
    expect(result.current.proxyOriginOverride).toBe('');
    expect(result.current.defaultProxyOrigin).toBe('https://proxy.example.com');
  });
});
