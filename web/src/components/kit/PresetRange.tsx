import { useRangeLoading } from '../../lib/hooks/useShownRange';
import { TIME_PRESET_OPTIONS, type TimePreset } from '../../lib/timePresets';
import { Spinner } from '../ui/primitives';
import { RangeControl } from './RangeControl';

/** A range of presets; it says so while the figures are still the old ones. */
export function PresetRange({
  range,
  onChange,
  ariaLabel = 'Time range',
}: {
  range: TimePreset;
  onChange: (range: TimePreset) => void;
  ariaLabel?: string;
}) {
  const loading = useRangeLoading(range);
  return (
    <div className="flex items-center gap-2">
      <span role="status" className="inline-flex size-4 shrink-0">
        {loading ? (
          <>
            <Spinner />
            <span className="sr-only">Loading the new range</span>
          </>
        ) : null}
      </span>
      <RangeControl
        ariaLabel={ariaLabel}
        presets={TIME_PRESET_OPTIONS}
        value={range}
        onChange={(next) => {
          if (typeof next === 'string') onChange(next);
        }}
      />
    </div>
  );
}
