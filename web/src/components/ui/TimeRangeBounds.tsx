import { useEffect, useState } from 'react';
import { mergeDateIntoField } from '../../lib/calendarDate';
import { useTimezone } from '../../lib/locale';
import { formatInTimezone } from '../../lib/timezone';
import { DateTimeField, parseBound } from './DateTimeField';
import { Button, cx, Hint } from './primitives';

export interface TimeRangeBoundsProps {
  readonly since?: number;
  readonly until?: number;
  readonly onCommit: (bounds: { since?: number; until?: number }) => void;
}

/**
 * Absolute-time entry beside the density strip. The brush cannot express
 * second precision or a far-past window, so this path stays available; an
 * unparseable draft is rejected without disturbing the committed selection.
 */
export function TimeRangeBounds({
  since,
  until,
  onCommit,
}: TimeRangeBoundsProps) {
  const { effective: tz } = useTimezone();
  const [sinceStr, setSinceStr] = useState('');
  const [untilStr, setUntilStr] = useState('');
  const [sinceError, setSinceError] = useState<string | undefined>();
  const [untilError, setUntilError] = useState<string | undefined>();

  useEffect(() => {
    setSinceStr(
      since != null ? formatInTimezone(since * 1000, tz).replace('T', ' ') : '',
    );
    setSinceError(undefined);
  }, [since, tz]);
  useEffect(() => {
    setUntilStr(
      until != null ? formatInTimezone(until * 1000, tz).replace('T', ' ') : '',
    );
    setUntilError(undefined);
  }, [until, tz]);

  const empty = sinceStr.trim() === '' && untilStr.trim() === '';
  const commit = () => {
    if (empty) return;
    const parsedSince =
      sinceStr === ''
        ? { ts: undefined, err: undefined }
        : parseBound(sinceStr, untilStr, tz, 'since');
    const parsedUntil =
      untilStr === ''
        ? { ts: undefined, err: undefined }
        : parseBound(untilStr, sinceStr, tz, 'until');
    const isFuture =
      parsedSince.ts != null && parsedSince.ts > Date.now() / 1000;
    setSinceError(
      parsedSince.err ?? (isFuture ? 'Must be in the past' : undefined),
    );
    setUntilError(parsedUntil.err);
    if (parsedSince.err != null || parsedUntil.err != null || isFuture) return;
    if (
      parsedSince.ts != null &&
      parsedUntil.ts != null &&
      parsedSince.ts > parsedUntil.ts
    ) {
      setUntilError('Must be after start');
      return;
    }
    onCommit({ since: parsedSince.ts, until: parsedUntil.ts });
  };

  return (
    // The errors stand below the fields, so the fields and the button line up
    // at their top.
    <form
      noValidate
      className="flex flex-col gap-4 sm:flex-row sm:flex-wrap sm:items-start sm:gap-3"
      onSubmit={(event) => {
        event.preventDefault();
        commit();
      }}
    >
      <DateTimeField
        label="From"
        aria-label="Range start"
        error={sinceError}
        value={sinceStr}
        onChange={setSinceStr}
        onPickDate={(isoDate) =>
          setSinceStr(mergeDateIntoField(sinceStr, isoDate, 'since'))
        }
      />
      <DateTimeField
        label="To"
        aria-label="Range end"
        placeholder="Now"
        error={untilError}
        value={untilStr}
        onChange={setUntilStr}
        onPickDate={(isoDate) =>
          setUntilStr(mergeDateIntoField(untilStr, isoDate, 'until'))
        }
      />
      <Hint label={empty ? 'Enter a start or an end' : null}>
        <Button
          type="submit"
          aria-disabled={empty || undefined}
          className={cx('sm:mt-6', empty && 'control-disabled')}
        >
          Apply
        </Button>
      </Hint>
    </form>
  );
}
