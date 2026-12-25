import { ArrowLeft } from 'lucide-react';
import type { ReactNode } from 'react';
import type { PluginEntry } from '../../../lib/queries';
import { CopyField } from '../../kit/CopyField';
import { pluginSummary, slotName } from '../../plugins/slots/model';
import { Button, Drawer, Section } from '../../ui/primitives';

function Part({
  title,
  testId,
  children,
}: {
  title: string;
  testId: string;
  children: ReactNode;
}) {
  return (
    <section data-testid={testId}>
      <h3 className="text-body font-medium text-text">{title}</h3>
      <div className="mt-0.5 max-w-[65ch] text-body text-text-muted">
        {children}
      </div>
    </section>
  );
}

/** What one plugin does, opened from its step without leaving the draft. */
export function PluginDetailDrawer({
  plugin,
  open,
  onOpenChange,
}: {
  plugin: PluginEntry | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  if (!plugin) return null;
  const { metadata, supported_slots: slots } = plugin;
  return (
    <Drawer
      open={open}
      onOpenChange={onOpenChange}
      width="lg"
      title={plugin.name}
      description={[
        plugin.is_builtin ? 'Built-in' : 'Uploaded',
        slots?.length ? slots.map(slotName).join(' and ') : 'unknown kind',
      ].join(' ')}
    >
      <div className="flex flex-col gap-8 px-4 pt-3 pb-5">
        <Button
          variant="ghost"
          className="-mb-5 -ml-3 self-start"
          iconLeft={<ArrowLeft aria-hidden="true" strokeWidth={1.75} />}
          onClick={() => onOpenChange(false)}
        >
          Back to routing
        </Button>
        <div className="flex flex-col gap-5">
          <Part title="What it does" testId="plugin-purpose">
            {pluginSummary(plugin)}
          </Part>
          {metadata ? (
            <>
              <Part title="Keeps" testId="plugin-keeps">
                {metadata.keeps}
              </Part>
              <Part title="Drops" testId="plugin-drops">
                {metadata.drops}
              </Part>
              <Part
                title="When nothing would be left"
                testId="plugin-empty-behavior"
              >
                {metadata.empty_behavior}
              </Part>
              <Part title="Examples" testId="plugin-examples">
                <ul className="list-disc space-y-1 pl-4">
                  {metadata.examples.map((example) => (
                    <li key={example}>{example}</li>
                  ))}
                </ul>
              </Part>
            </>
          ) : plugin.usage ? (
            <Part title="How to use it" testId="plugin-usage">
              {plugin.usage}
            </Part>
          ) : null}
        </div>
        <Section title="Technical details">
          <div className="flex flex-col gap-4">
            {plugin.wire_version !== undefined ? (
              <p className="text-body text-text-muted">
                Wire version{' '}
                <span className="text-text tabular-nums">
                  {plugin.wire_version}
                </span>
              </p>
            ) : null}
            <CopyField label="SHA-256" value={plugin.sha256_hex} />
            <CopyField label="Plugin ID" value={plugin.id} />
          </div>
        </Section>
      </div>
    </Drawer>
  );
}
