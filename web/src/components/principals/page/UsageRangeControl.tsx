import { usePageRange } from '../../../lib/hooks/usePageRange';
import { PresetRange } from '../../kit/PresetRange';

/** The one range behind every figure of a principal and of the list. */
export function UsageRangeControl() {
  const { range, setRange } = usePageRange();
  return (
    <PresetRange
      ariaLabel="Usage time range"
      range={range}
      onChange={setRange}
    />
  );
}
