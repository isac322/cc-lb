// @vitest-environment jsdom

import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { renderToString } from 'react-dom/server';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { useLocale, useTimezone } from '../../locale';
import { initTheme, useTheme } from '../../theme';
import {
  followLinkedTimeRange,
  TIME_PRESETS,
  useSharedTimeRange,
} from '../../timePresets';

const SYSTEM_THEME_QUERY = '(prefers-color-scheme: light)';
const THEME_INIT_SCRIPT = readFileSync(
  `${import.meta.dirname}/../../../../public/theme-init.js`,
  'utf8',
);

function runThemeInitScript() {
  runInNewContext(THEME_INIT_SCRIPT, {
    document,
    localStorage: window.localStorage,
  });
}

let prefersLight = false;
let mediaListeners: Set<(event: MediaQueryListEvent) => void>;
let addMediaListener: (
  type: string,
  listener: EventListenerOrEventListenerObject | null,
) => void;
let removeMediaListener: (
  type: string,
  listener: EventListenerOrEventListenerObject | null,
) => void;

function LocaleProbe({ id }: { id: string }) {
  const { locale, effective: effectiveLocale, setLocale } = useLocale();
  const { timezone, effective: effectiveTimezone, setTimezone } = useTimezone();

  return (
    <div>
      <span data-testid={`${id}-locale`}>
        {locale}|{effectiveLocale}
      </span>
      <span data-testid={`${id}-timezone`}>
        {timezone}|{effectiveTimezone}
      </span>
      <button type="button" onClick={() => setLocale('ko-KR')}>
        {id} Korean
      </button>
      <button type="button" onClick={() => setTimezone('Asia/Seoul')}>
        {id} Seoul
      </button>
    </div>
  );
}

function ThemeProbe({ id }: { id: string }) {
  const { theme, effective, setTheme } = useTheme();

  return (
    <div>
      <span data-testid={`${id}-theme`}>{theme}</span>
      <span data-testid={`${id}-toaster-theme`}>{effective}</span>
      <button type="button" onClick={() => setTheme('light')}>
        {id} Light
      </button>
      <button type="button" onClick={() => setTheme('dark')}>
        {id} Dark
      </button>
      <button type="button" onClick={() => setTheme('system')}>
        {id} System
      </button>
    </div>
  );
}

function AllPreferencesProbe() {
  useLocale();
  useTimezone();
  useTheme();
  useSharedTimeRange();
  return null;
}

function TimeRangeProbe({ id }: { id: string }) {
  const { range, setRange } = useSharedTimeRange();

  return (
    <div>
      <span data-testid={`${id}-range`}>{range}</span>
      <button type="button" onClick={() => setRange('1h')}>
        {id} hour
      </button>
    </div>
  );
}

function TimeRangeServerProbe() {
  const { range } = useSharedTimeRange();
  return <span>{range}</span>;
}

function ServerProbe() {
  const locale = useLocale();
  const timezone = useTimezone();
  const theme = useTheme();

  const value = [
    locale.locale,
    locale.effective,
    timezone.timezone,
    timezone.effective,
    theme.theme,
    theme.effective,
  ].join('|');
  return <span>{value}</span>;
}

beforeEach(() => {
  window.localStorage.clear();
  window.sessionStorage.clear();
  document.documentElement.removeAttribute('data-theme');
  prefersLight = false;
  mediaListeners = new Set();
  addMediaListener = vi.fn(
    (type: string, listener: EventListenerOrEventListenerObject | null) => {
      if (type === 'change' && typeof listener === 'function') {
        mediaListeners.add(
          listener as unknown as (event: MediaQueryListEvent) => void,
        );
      }
    },
  );
  removeMediaListener = vi.fn(
    (type: string, listener: EventListenerOrEventListenerObject | null) => {
      if (type === 'change' && typeof listener === 'function') {
        mediaListeners.delete(
          listener as unknown as (event: MediaQueryListEvent) => void,
        );
      }
    },
  );
  vi.stubGlobal(
    'matchMedia',
    vi.fn(
      (query: string) =>
        ({
          get matches() {
            return prefersLight;
          },
          media: query,
          onchange: null,
          addEventListener: addMediaListener,
          removeEventListener: removeMediaListener,
          addListener: vi.fn(),
          removeListener: vi.fn(),
          dispatchEvent: vi.fn(() => true),
        }) as unknown as MediaQueryList,
    ),
  );
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  window.localStorage.clear();
  window.sessionStorage.clear();
  document.documentElement.removeAttribute('data-theme');
});

describe('locale and timezone preferences', () => {
  test('shares setters across mounted consumers and follows external storage changes', () => {
    const systemLocale = window.navigator.language || 'en-US';
    const systemTimezone = Intl.DateTimeFormat().resolvedOptions().timeZone;

    render(
      <>
        <LocaleProbe id="first" />
        <LocaleProbe id="second" />
      </>,
    );

    expect(screen.getByTestId('first-locale').textContent).toBe(
      `auto|${systemLocale}`,
    );
    expect(screen.getByTestId('second-timezone').textContent).toBe(
      `auto|${systemTimezone}`,
    );

    fireEvent.click(screen.getByRole('button', { name: 'first Korean' }));
    expect(screen.getByTestId('first-locale').textContent).toBe('ko-KR|ko-KR');
    expect(screen.getByTestId('second-locale').textContent).toBe('ko-KR|ko-KR');

    fireEvent.click(screen.getByRole('button', { name: 'second Seoul' }));
    expect(screen.getByTestId('first-timezone').textContent).toBe(
      'Asia/Seoul|Asia/Seoul',
    );
    expect(screen.getByTestId('second-timezone').textContent).toBe(
      'Asia/Seoul|Asia/Seoul',
    );

    act(() => {
      window.localStorage.setItem('cclb.locale', 'en-US');
      window.dispatchEvent(
        new StorageEvent('storage', {
          key: 'cclb.locale',
          newValue: 'en-US',
        }),
      );
      window.localStorage.setItem('cclb.timezone', 'UTC');
      window.dispatchEvent(
        new StorageEvent('storage', {
          key: 'cclb.timezone',
          newValue: 'UTC',
        }),
      );
    });

    expect(screen.getByTestId('first-locale').textContent).toBe('en-US|en-US');
    expect(screen.getByTestId('second-locale').textContent).toBe('en-US|en-US');
    expect(screen.getByTestId('first-timezone').textContent).toBe('UTC|UTC');
    expect(screen.getByTestId('second-timezone').textContent).toBe('UTC|UTC');
  });
});

describe('theme preference', () => {
  test.each(['light', 'dark', 'system'] as const)(
    'applies a stored %s theme before React mounts',
    (theme) => {
      document.documentElement.setAttribute('data-theme', 'system');
      window.localStorage.setItem('cclb.theme', theme);

      runThemeInitScript();

      expect(document.documentElement.getAttribute('data-theme')).toBe(theme);
    },
  );

  test.each([
    { storedTheme: null, description: 'missing storage' },
    { storedTheme: 'invalid', description: 'invalid storage' },
  ])('preserves system for $description', ({ storedTheme }) => {
    document.documentElement.setAttribute('data-theme', 'system');
    if (storedTheme === null) {
      window.localStorage.removeItem('cclb.theme');
    } else {
      window.localStorage.setItem('cclb.theme', storedTheme);
    }

    runThemeInitScript();

    expect(document.documentElement.getAttribute('data-theme')).toBe('system');
  });

  test('preserves system and swallows storage errors', () => {
    document.documentElement.setAttribute('data-theme', 'system');
    const storageGetItem = vi
      .spyOn(Storage.prototype, 'getItem')
      .mockImplementation(() => {
        throw new Error('storage unavailable');
      });
    const consoleError = vi.spyOn(console, 'error');

    expect(() => runThemeInitScript()).not.toThrow();

    expect(storageGetItem).toHaveBeenCalled();
    expect(document.documentElement.getAttribute('data-theme')).toBe('system');
    expect(consoleError).not.toHaveBeenCalled();
  });

  test('keeps initTheme applying the stored selection before React mounts', () => {
    window.localStorage.setItem('cclb.theme', 'light');

    initTheme();

    expect(document.documentElement.getAttribute('data-theme')).toBe('light');
  });

  test('keeps mounted consumers, document theme, and effective theme synchronized', () => {
    render(
      <>
        <ThemeProbe id="first" />
        <ThemeProbe id="second" />
      </>,
    );

    expect(screen.getByTestId('first-theme').textContent).toBe('system');
    expect(screen.getByTestId('first-toaster-theme').textContent).toBe('dark');
    expect(document.documentElement.getAttribute('data-theme')).toBe('system');

    fireEvent.click(screen.getByRole('button', { name: 'first Light' }));
    expect(screen.getByTestId('first-theme').textContent).toBe('light');
    expect(screen.getByTestId('second-theme').textContent).toBe('light');
    expect(screen.getByTestId('second-toaster-theme').textContent).toBe(
      'light',
    );
    expect(document.documentElement.getAttribute('data-theme')).toBe('light');

    fireEvent.click(screen.getByRole('button', { name: 'second System' }));
    expect(screen.getByTestId('first-theme').textContent).toBe('system');
    expect(screen.getByTestId('first-toaster-theme').textContent).toBe('dark');
    expect(document.documentElement.getAttribute('data-theme')).toBe('system');

    act(() => {
      prefersLight = true;
      const event = {
        matches: true,
        media: SYSTEM_THEME_QUERY,
      } as MediaQueryListEvent;
      for (const listener of [...mediaListeners]) listener(event);
    });

    expect(screen.getByTestId('first-toaster-theme').textContent).toBe('light');
    expect(screen.getByTestId('second-toaster-theme').textContent).toBe(
      'light',
    );
    expect(document.documentElement.getAttribute('data-theme')).toBe('system');

    fireEvent.click(screen.getByRole('button', { name: 'first Dark' }));
    expect(screen.getByTestId('first-theme').textContent).toBe('dark');
    expect(screen.getByTestId('second-toaster-theme').textContent).toBe('dark');
    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
    expect(mediaListeners.size).toBe(0);

    act(() => {
      window.localStorage.setItem('cclb.theme', 'light');
      window.dispatchEvent(
        new StorageEvent('storage', {
          key: 'cclb.theme',
          newValue: 'light',
        }),
      );
    });

    expect(screen.getByTestId('first-theme').textContent).toBe('light');
    expect(screen.getByTestId('second-toaster-theme').textContent).toBe(
      'light',
    );
    expect(document.documentElement.getAttribute('data-theme')).toBe('light');
  });
});

describe('shared time range preference', () => {
  test('defaults to 7d and persists only through the setter', () => {
    render(
      <>
        <TimeRangeProbe id="first" />
        <TimeRangeProbe id="second" />
      </>,
    );

    expect(screen.getByTestId('first-range').textContent).toBe('7d');
    expect(screen.getByTestId('second-range').textContent).toBe('7d');
    expect(window.localStorage.getItem('cclb.timeRange')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'first hour' }));

    expect(screen.getByTestId('first-range').textContent).toBe('1h');
    expect(screen.getByTestId('second-range').textContent).toBe('1h');
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('1h');
  });

  test('restores a valid persisted preset', () => {
    for (const preset of TIME_PRESETS) {
      window.localStorage.setItem('cclb.timeRange', preset);
      const view = render(<TimeRangeProbe id={preset} />);
      expect(screen.getByTestId(`${preset}-range`).textContent).toBe(preset);
      view.unmount();
    }
  });

  test('ignores stored values outside the preset set without rewriting them', () => {
    for (const [index, stored] of ['all', '30d'].entries()) {
      window.localStorage.setItem('cclb.timeRange', stored);
      const view = render(<TimeRangeProbe id={`bad-${index}`} />);
      expect(screen.getByTestId(`bad-${index}-range`).textContent).toBe('7d');
      view.unmount();
    }
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('30d');
  });

  test('falls back to the default and stays responsive when storage fails', () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('denied');
    });

    render(<TimeRangeProbe id="private" />);
    expect(screen.getByTestId('private-range').textContent).toBe('7d');

    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('denied');
    });
    fireEvent.click(screen.getByRole('button', { name: 'private hour' }));
    expect(screen.getByTestId('private-range').textContent).toBe('1h');
  });

  test('a linked range holds for this tab until one is chosen in it', () => {
    window.localStorage.setItem('cclb.timeRange', '6h');
    followLinkedTimeRange('24h');
    // Pages without a range come between, such as Logs.
    render(<TimeRangeProbe id="before" />).unmount();
    render(<TimeRangeProbe id="tab" />);
    expect(screen.getByTestId('tab-range').textContent).toBe('24h');
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('6h');

    act(() => {
      window.localStorage.setItem('cclb.timeRange', '7d');
      window.dispatchEvent(
        new StorageEvent('storage', { key: 'cclb.timeRange', newValue: '7d' }),
      );
    });
    expect(screen.getByTestId('tab-range').textContent).toBe('24h');

    fireEvent.click(screen.getByRole('button', { name: 'tab hour' }));
    expect(screen.getByTestId('tab-range').textContent).toBe('1h');
    cleanup();
    render(<TimeRangeProbe id="after" />);
    expect(screen.getByTestId('after-range').textContent).toBe('1h');
  });

  test('a denied session storage does not cost the stored range', () => {
    window.localStorage.setItem('cclb.timeRange', '6h');
    vi.spyOn(window, 'sessionStorage', 'get').mockImplementation(() => {
      throw new Error('denied');
    });
    render(<TimeRangeProbe id="denied" />);
    expect(screen.getByTestId('denied-range').textContent).toBe('6h');
    fireEvent.click(screen.getByRole('button', { name: 'denied hour' }));
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('1h');
    vi.restoreAllMocks();
  });

  test('follows cross-tab storage events without writing back', () => {
    render(
      <>
        <TimeRangeProbe id="first" />
        <TimeRangeProbe id="second" />
      </>,
    );

    act(() => {
      window.localStorage.setItem('cclb.timeRange', '6h');
      window.dispatchEvent(
        new StorageEvent('storage', {
          key: 'cclb.timeRange',
          newValue: '6h',
        }),
      );
    });

    expect(screen.getByTestId('first-range').textContent).toBe('6h');
    expect(screen.getByTestId('second-range').textContent).toBe('6h');

    act(() => {
      window.localStorage.setItem('cclb.timeRange', 'nonsense');
      window.dispatchEvent(
        new StorageEvent('storage', {
          key: 'cclb.timeRange',
          newValue: 'nonsense',
        }),
      );
    });

    expect(screen.getByTestId('first-range').textContent).toBe('7d');
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('nonsense');

    act(() => {
      window.localStorage.clear();
      window.dispatchEvent(
        new StorageEvent('storage', { key: null, newValue: null }),
      );
    });

    expect(screen.getByTestId('first-range').textContent).toBe('7d');
  });
});

test('does not publish a new snapshot when stored values are unchanged', () => {
  let localeRenders = 0;
  let themeRenders = 0;

  function LocaleRenderCounter() {
    useLocale();
    localeRenders += 1;
    return null;
  }

  function ThemeRenderCounter() {
    useTheme();
    themeRenders += 1;
    return null;
  }

  render(
    <>
      <LocaleRenderCounter />
      <ThemeRenderCounter />
    </>,
  );
  const initialLocaleRenders = localeRenders;
  const initialThemeRenders = themeRenders;

  act(() => {
    window.dispatchEvent(
      new StorageEvent('storage', {
        key: 'cclb.locale',
        newValue: null,
      }),
    );
    window.dispatchEvent(
      new StorageEvent('storage', {
        key: 'cclb.theme',
        newValue: null,
      }),
    );
  });

  expect(localeRenders).toBe(initialLocaleRenders);
  expect(themeRenders).toBe(initialThemeRenders);
});

test('reuses cached client snapshots until a preference source changes', () => {
  const getItem = vi.spyOn(Storage.prototype, 'getItem');
  const resolvedOptions = vi.spyOn(
    Intl.DateTimeFormat.prototype,
    'resolvedOptions',
  );
  const view = render(
    <>
      <LocaleProbe id="cache" />
      <ThemeProbe id="cache" />
    </>,
  );
  const readCount = (key: string) =>
    getItem.mock.calls.filter(([storedKey]) => storedKey === key).length;
  const initialReads = {
    locale: readCount('cclb.locale'),
    timezone: readCount('cclb.timezone'),
    theme: readCount('cclb.theme'),
  };
  const initialTimezoneResolutions = resolvedOptions.mock.calls.length;

  expect(initialReads.locale).toBeGreaterThan(0);
  expect(initialReads.timezone).toBeGreaterThan(0);
  expect(initialReads.theme).toBeGreaterThan(0);
  expect(initialTimezoneResolutions).toBeGreaterThan(0);

  view.rerender(
    <>
      <LocaleProbe id="cache" />
      <ThemeProbe id="cache" />
    </>,
  );
  expect(readCount('cclb.locale')).toBe(initialReads.locale);
  expect(readCount('cclb.timezone')).toBe(initialReads.timezone);
  expect(readCount('cclb.theme')).toBe(initialReads.theme);
  expect(resolvedOptions).toHaveBeenCalledTimes(initialTimezoneResolutions);

  fireEvent.click(screen.getByRole('button', { name: 'cache Korean' }));
  fireEvent.click(screen.getByRole('button', { name: 'cache Light' }));
  expect(screen.getByTestId('cache-locale').textContent).toBe('ko-KR|ko-KR');
  expect(screen.getByTestId('cache-theme').textContent).toBe('light');
  expect(readCount('cclb.locale')).toBe(initialReads.locale);
  expect(readCount('cclb.timezone')).toBe(initialReads.timezone);
  expect(readCount('cclb.theme')).toBe(initialReads.theme);
  expect(resolvedOptions).toHaveBeenCalledTimes(initialTimezoneResolutions);

  act(() => {
    window.localStorage.setItem('cclb.timezone', 'UTC');
    window.dispatchEvent(
      new StorageEvent('storage', {
        key: 'cclb.timezone',
        newValue: 'UTC',
      }),
    );
  });
  expect(screen.getByTestId('cache-timezone').textContent).toBe('UTC|UTC');
  expect(readCount('cclb.locale')).toBe(initialReads.locale);
  expect(readCount('cclb.timezone')).toBe(initialReads.timezone + 1);
  expect(readCount('cclb.theme')).toBe(initialReads.theme);
  expect(resolvedOptions).toHaveBeenCalledTimes(initialTimezoneResolutions);

  const readsAfterStorage = getItem.mock.calls.length;
  view.rerender(
    <>
      <LocaleProbe id="cache" />
      <ThemeProbe id="cache" />
    </>,
  );
  expect(getItem).toHaveBeenCalledTimes(readsAfterStorage);
  expect(resolvedOptions).toHaveBeenCalledTimes(initialTimezoneResolutions);
});

test('removes shared storage and system theme listeners after the last unmount', () => {
  const addWindowListener = vi.spyOn(window, 'addEventListener');
  const removeWindowListener = vi.spyOn(window, 'removeEventListener');
  const { unmount } = render(<AllPreferencesProbe />);
  const storageListeners = addWindowListener.mock.calls
    .filter(([type]) => type === 'storage')
    .map(([, listener]) => listener);

  expect(storageListeners.length).toBeGreaterThan(0);
  expect(mediaListeners.size).toBe(1);

  unmount();

  for (const listener of storageListeners) {
    expect(removeWindowListener).toHaveBeenCalledWith('storage', listener);
  }
  expect(removeMediaListener).toHaveBeenCalled();
  expect(mediaListeners.size).toBe(0);
});

test('uses stable server defaults instead of browser preference state', () => {
  window.localStorage.setItem('cclb.locale', 'ko-KR');
  window.localStorage.setItem('cclb.timezone', 'Asia/Seoul');
  window.localStorage.setItem('cclb.theme', 'light');

  const first = renderToString(<ServerProbe />);
  const second = renderToString(<ServerProbe />);

  expect(first).toBe('<span>auto|en-US|auto|UTC|dark|dark</span>');
  expect(second).toBe(first);
});

test('uses a stable server snapshot for the shared time range', () => {
  window.localStorage.setItem('cclb.timeRange', '1h');

  const first = renderToString(<TimeRangeServerProbe />);

  expect(first).toBe('<span>7d</span>');
  expect(renderToString(<TimeRangeServerProbe />)).toBe(first);
});
