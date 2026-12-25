import { PresetRange } from '../../kit/PresetRange';
import { useUsageRange } from './useUsageRange';

/** The one range behind every figure of a principal and of the list. */
export function UsageRangeControl() {
  const { range, setRange } = useUsageRange();
  return (
    <PresetRange
      ariaLabel="Usage time range"
      range={range}
      onChange={setRange}
    />
  );
}
