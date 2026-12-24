import { Input } from '@ui-sdk/react/input';
import type { Upstream } from '../../lib/api';
import { formatLocationList } from '../../lib/vertexLocations';
import { DetailFact } from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import { Field, INPUT_CLASS } from '../ui/primitives';

const PROCESSING_NOTICE =
  'cc-lb may process requests in these locations when the primary location does not serve the model.';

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
          : `Optional. Separate with commas, most preferred first. ${PROCESSING_NOTICE} If empty, global also uses us and eu; any other location is the only one used.`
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

export function FallbackLocationsHelp() {
  return <HelpIcon label="Fallback locations" text={PROCESSING_NOTICE} />;
}

/** Shown only when the operator allowed locations beyond the primary. */
export function FallbackLocationsFact({
  vertex,
}: {
  vertex: Upstream['vertex'];
}) {
  if (!vertex?.fallback_locations?.length) return null;
  return (
    <DetailFact label="Fallback locations">
      <span className="inline-flex items-center gap-1.5">
        <span className="wrap-anywhere font-mono text-data">
          {formatLocationList(vertex.fallback_locations)}
        </span>
        <FallbackLocationsHelp />
      </span>
    </DetailFact>
  );
}
