import { TIME_PRESET_OPTIONS, type TimePreset } from '../../../lib/timePresets';
import { RangeControl } from '../../kit/RangeControl';
import { useUsageRange } from './useUsageRange';

/** The one range behind every figure of a principal and of the list. */
export function UsageRangeControl() {
  const { range, setRange } = useUsageRange();
  return (
    <RangeControl<TimePreset>
      ariaLabel="Usage time range"
      value={range}
      presets={TIME_PRESET_OPTIONS}
      onChange={(next) => {
        if (typeof next === 'string') setRange(next);
      }}
    />
  );
}
