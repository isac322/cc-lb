import { Input } from '@ui-sdk/react/input';
import type { Upstream } from '../../lib/api';
import { formatLocationList } from '../../lib/vertexLocations';
import { ValueRow } from '../kit/ValueRow';
import { Field, INPUT_CLASS } from '../ui/primitives';

export function FallbackLocationsField({
  value,
  onChange,
  customBaseUrl,
  disabled = false,
  readOnly = false,
}: {
  value: string;
  onChange: (value: string) => void;
  /** Each location has its own Google host, so a custom URL excludes them. */
  customBaseUrl: boolean;
  disabled?: boolean;
  readOnly?: boolean;
}) {
  return (
    <Field
      label="Fallback locations"
      hint={
        customBaseUrl
          ? 'Not available with a custom base URL.'
          : 'cc-lb may process requests in these locations. Separate with commas, most preferred first. If empty, global also uses us and eu.'
      }
    >
      <Input
        className={INPUT_CLASS}
        value={value}
        spellCheck={false}
        // A list that conflicts with a new custom URL must stay clearable.
        disabled={disabled || (customBaseUrl && value === '')}
        readOnly={readOnly}
        onChange={(event) => onChange(event.target.value)}
      />
    </Field>
  );
}

/**
 * Where a Vertex upstream may run a model its location does not serve, or null
 * when it has no such places. `global` uses `us` and `eu` unless told otherwise.
 */
export function fallbackLocationsWords({
  vertex,
  base_url,
}: Pick<Upstream, 'vertex' | 'base_url'>): {
  value: string;
  note?: string;
} | null {
  if (!vertex || vertex.express) return null;
  const chosen = formatLocationList(vertex.fallback_locations);
  if (chosen) return { value: chosen };
  if (base_url) return null;
  return (vertex.location ?? 'global') === 'global'
    ? { value: 'us, eu', note: 'automatic' }
    : { value: 'None' };
}

export function FallbackLocationsRow({
  upstream,
  onEdit,
}: {
  upstream: Upstream;
  /** Opens the dialog that holds project and locations. */
  onEdit?: () => void;
}) {
  const words = fallbackLocationsWords(upstream);
  return words ? (
    <ValueRow
      label="Fallback locations"
      editLabel="Edit fallback locations"
      value={words.value}
      note={words.note}
      onEdit={onEdit}
    />
  ) : null;
}
