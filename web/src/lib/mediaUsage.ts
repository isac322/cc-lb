import type { MediaUsage } from './api';
import { fmtN } from './format';

type MediaUnitKey = Exclude<keyof MediaUsage, 'delegated'>;

const MEDIA_UNITS: readonly {
  key: MediaUnitKey;
  label: string;
  unit: 'count' | 'seconds';
}[] = [
  { key: 'images', label: 'Images generated', unit: 'count' },
  { key: 'output_video_seconds', label: 'Video generated', unit: 'seconds' },
  { key: 'input_video_seconds', label: 'Video input', unit: 'seconds' },
  { key: 'audio_seconds', label: 'Audio transcribed', unit: 'seconds' },
  { key: 'session_seconds', label: 'Voice session', unit: 'seconds' },
  { key: 'segmented_images', label: 'Images segmented', unit: 'count' },
  { key: 'segmented_frames', label: 'Frames segmented', unit: 'count' },
  { key: 'web_search_queries', label: 'Web searches', unit: 'count' },
];

export interface MediaUnitRow {
  key: MediaUnitKey;
  label: string;
  formatted: string;
}

/** Non-token units a request used, in display order. Zero units are omitted. */
export function mediaUnitRows(
  usage: MediaUsage | null | undefined,
): MediaUnitRow[] {
  if (!usage) return [];
  const rows: MediaUnitRow[] = [];
  for (const { key, label, unit } of MEDIA_UNITS) {
    const value = usage[key];
    if (value === undefined || value <= 0) continue;
    rows.push({
      key,
      label,
      formatted:
        unit === 'seconds'
          ? `${value.toLocaleString('en-US', { maximumFractionDigits: 2 })} s`
          : fmtN(value),
    });
  }
  return rows;
}

export function hasMediaUnits(usage: MediaUsage | null | undefined): boolean {
  return mediaUnitRows(usage).length > 0;
}
