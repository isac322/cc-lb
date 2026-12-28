import { useSettingsMarker } from '../settings-config/marker';
import { cx } from '../ui/primitives';

/**
 * Settings edits that are not saved, or saved but not running yet. The words
 * where there is room, else a dot on the corner of an icon.
 */
export function SettingsBadge({
  form = 'words',
}: {
  form?: 'words' | 'corner';
}) {
  const { label, tone, srLabel } = useSettingsMarker();
  if (label === null) return null;
  const warn = tone === 'warn';
  return (
    <span
      className={
        form === 'words'
          ? cx(
              'ml-auto whitespace-nowrap text-caption font-medium',
              warn ? 'text-warn-text' : 'text-text-muted',
            )
          : 'shell-corner pt-0.5'
      }
    >
      {form === 'words' ? (
        <span aria-hidden="true">{label}</span>
      ) : (
        <span
          aria-hidden="true"
          className={cx('status-dot block!', warn ? 'warn' : 'neutral')}
        />
      )}
      <span className="sr-only">{`, ${srLabel ?? label}`}</span>
    </span>
  );
}
