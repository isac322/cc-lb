import { type Theme, useTheme } from '../lib/theme';
import { SegmentedControl, type SegmentedOption } from './ui/primitives';

const OPTIONS: readonly SegmentedOption<Theme>[] = [
  { value: 'dark', label: 'Night' },
  { value: 'light', label: 'Day' },
  { value: 'system', label: 'System' },
];

/** Night (graphite), Day (pale graphite), or whatever the system uses. */
export function ThemeToggle() {
  const { theme, setTheme } = useTheme();
  return (
    <SegmentedControl
      ariaLabel="Theme"
      value={theme}
      onChange={setTheme}
      options={OPTIONS}
    />
  );
}
