import { Radio, RadioGroup } from '@ui-sdk/react/radio';
import { cx } from '../ui/primitives';
import { ClientMark, CONNECT_CLIENTS, isConnectClientId } from './clients';
import type { ConnectClientId } from './connectGenerators';

/** One tile per supported tool; the chosen one is filled, with an accent mark. */
export function ToolPicker({
  value,
  onChange,
}: {
  value: ConnectClientId;
  onChange: (client: ConnectClientId) => void;
}) {
  return (
    <div className="@container">
      <RadioGroup
        aria-label="Tool"
        value={value}
        onValueChange={(next) => {
          if (isConnectClientId(next) && next !== value) onChange(next);
        }}
        loop
        className="grid grid-cols-1 gap-2 @[15rem]:grid-cols-2 @2xl:grid-cols-4"
      >
        {CONNECT_CLIENTS.map((client) => (
          <Radio
            key={client.id}
            value={client.id}
            // The shown one can be a stand-in for what a link got wrong.
            onClick={() => {
              if (client.id === value) onChange(value);
            }}
            className={cx(
              'gate-quiet flex min-h-13 min-w-0 items-center gap-3 rounded-xs bg-raise px-4 py-2 text-left text-body font-medium transition-colors',
              'focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
              client.id === value
                ? 'text-text'
                : 'text-text-muted hover:bg-raise-2 hover:text-text',
            )}
          >
            <ClientMark client={client.id} />
            <span className="min-w-0">{client.label}</span>
          </Radio>
        ))}
      </RadioGroup>
    </div>
  );
}
