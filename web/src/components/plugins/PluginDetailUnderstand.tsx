import type { ReactNode } from 'react';
import { PROVIDER_LABELS, type ProviderFamily } from '../../lib/providers';
import type { PluginEntry } from '../../lib/queries';
import { HelpIcon } from '../ui/HelpIcon';
import { Badge, Card, Section } from '../ui/primitives';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
} from '../ui/Table';
import { SLOTS } from './slots/model';

const SLOT_DESCRIPTIONS: Record<string, string> = {
  router: 'Filters or reorders upstreams before a request is sent.',
  shape:
    'Modifies requests before they are sent and responses before they are returned.',
};

function getSlotForHook(hookName: string): string {
  if (
    hookName === 'filter' ||
    hookName.startsWith('filter_') ||
    hookName.startsWith('cc_lb_filter_')
  ) {
    return 'Router';
  }
  if (
    hookName === 'shape' ||
    hookName.startsWith('shape_') ||
    hookName.startsWith('cc_lb_shape_') ||
    hookName === 'transform_response' ||
    hookName.startsWith('transform_response_') ||
    hookName.startsWith('cc_lb_transform_response_') ||
    hookName === 'transform_sse_event' ||
    hookName.startsWith('transform_sse_event_') ||
    hookName.startsWith('cc_lb_transform_sse_event_') ||
    hookName === 'transform_realtime_frame' ||
    hookName.startsWith('transform_realtime_frame_') ||
    hookName.startsWith('cc_lb_transform_realtime_frame_')
  ) {
    return 'Shape';
  }
  return 'Unknown';
}

/** A labelled block in a section: 13px label above 14px copy. */
function Detail({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div>
      <dt className="text-label text-text-muted">{label}</dt>
      <dd className="mt-1 text-body text-text">{children}</dd>
    </div>
  );
}

export function PluginDetailUnderstand({ plugin }: { plugin: PluginEntry }) {
  const hooks = plugin.hook_metadata
    ? Object.entries(plugin.hook_metadata)
    : [];
  const descriptionText = plugin.description ?? plugin.label;
  return (
    <>
      <Section title="What this plugin does">
        <div>
          <dl className="space-y-5">
            {descriptionText ? (
              <Detail label="Description">{descriptionText}</Detail>
            ) : null}
            {plugin.usage ? (
              <Detail label="Usage">
                <span className="whitespace-pre-wrap">{plugin.usage}</span>
              </Detail>
            ) : null}
            <div>
              <dt className="inline-flex items-center gap-1.5 text-label text-text-muted">
                <span>Where it can run</span>
                {plugin.supported_slots?.length ? (
                  <HelpIcon
                    label="Plugin slots info"
                    text={plugin.supported_slots
                      .map((slot) => {
                        const label =
                          SLOTS.find((s) => s.id === slot)?.label ?? slot;
                        const desc = SLOT_DESCRIPTIONS[slot];
                        return desc ? `${label}: ${desc}` : label;
                      })
                      .join(' ')}
                  />
                ) : null}
              </dt>
              <dd className="mt-1.5 flex flex-wrap gap-2">
                {plugin.supported_slots && plugin.supported_slots.length > 0 ? (
                  plugin.supported_slots.map((slot) => (
                    <Badge key={slot} tone="neutral" className="shrink-0">
                      {SLOTS.find((s) => s.id === slot)?.label ?? slot}
                    </Badge>
                  ))
                ) : (
                  <Badge tone="warn">Unknown</Badge>
                )}
              </dd>
            </div>
            {plugin.supported_providers &&
            plugin.supported_providers.length > 0 ? (
              <div>
                <dt className="text-label text-text-muted">Providers</dt>
                <dd className="mt-1.5 flex flex-wrap gap-2">
                  {plugin.supported_providers.map((provider) => (
                    <Badge key={provider} tone="neutral" className="shrink-0">
                      {Object.hasOwn(PROVIDER_LABELS, provider)
                        ? PROVIDER_LABELS[provider as ProviderFamily]
                        : provider}
                    </Badge>
                  ))}
                </dd>
              </div>
            ) : null}
          </dl>
          {plugin.metadata && (
            <div className="mt-10">
              <h3 className="text-title-card text-text">Built-in metadata</h3>
              <dl className="mt-4 grid grid-cols-1 gap-x-6 gap-y-5 md:grid-cols-2">
                <Detail label="Purpose">{plugin.metadata.purpose}</Detail>
                <Detail label="Empty behavior">
                  {plugin.metadata.empty_behavior}
                </Detail>
                <Detail label="Keeps">{plugin.metadata.keeps}</Detail>
                <Detail label="Drops">{plugin.metadata.drops}</Detail>
              </dl>
              {plugin.metadata.examples &&
                plugin.metadata.examples.length > 0 && (
                  <div className="mt-5">
                    <div className="text-label text-text-muted">Examples</div>
                    <ul className="mt-1 list-disc space-y-1 pl-4 text-body text-text">
                      {plugin.metadata.examples.map((ex, i) => (
                        <li key={i}>{ex}</li>
                      ))}
                    </ul>
                  </div>
                )}
            </div>
          )}
        </div>
      </Section>
      {hooks.length > 0 && (
        // Below `lg` the detail is one column; hooks are the most technical
        // part, so they follow "Used by" and "Use this plugin" there.
        <Section title="Hooks" className="max-lg:order-last">
          {/* Phones: one stacked block per hook instead of a sideways-
              scrolling three-column table. */}
          <ul className="-mx-4 divide-y divide-row border-y border-row md:hidden">
            {hooks.map(([hookName, meta]) => (
              <li key={hookName} className="px-4 py-3">
                <div className="font-mono text-data text-text break-all">
                  {hookName}
                </div>
                <div className="mt-0.5 text-caption text-text-faint">
                  {getSlotForHook(hookName)} · wire v{meta.wire_version}
                  {meta.mode === 'noop' ? ' · No-op' : null}
                </div>
                {meta.description ? (
                  <p className="mt-2 text-body text-text-muted">
                    {meta.description}
                  </p>
                ) : null}
                {meta.usage ? (
                  <div className="mt-2">
                    <div className="text-label text-text-faint">Usage</div>
                    <p className="mt-0.5 text-body text-text-muted">
                      {meta.usage}
                    </p>
                  </div>
                ) : null}
              </li>
            ))}
          </ul>
          <Card className="hidden overflow-x-auto md:block">
            <Table className="min-w-[640px] table-fixed">
              <colgroup>
                <col className="w-[22%]" />
                <col />
                <col />
              </colgroup>
              <TableHead sticky={false}>
                <tr>
                  <TableHeadCell>Hook</TableHeadCell>
                  <TableHeadCell>Description</TableHeadCell>
                  <TableHeadCell>Usage</TableHeadCell>
                </tr>
              </TableHead>
              <tbody>
                {hooks.map(([hookName, meta]) => (
                  <tr
                    key={hookName}
                    className="border-b border-row last:border-b-0 align-top"
                  >
                    <TableCell className="py-3 align-top">
                      <div className="font-mono text-data text-text break-all">
                        {hookName}
                      </div>
                      <div className="mt-1 text-caption text-text-faint">
                        {getSlotForHook(hookName)} · wire v{meta.wire_version}
                        {meta.mode === 'noop' ? ' · No-op' : null}
                      </div>
                    </TableCell>
                    <TableCell className="py-3 align-top text-text-muted">
                      {meta.description || <EmptyValue />}
                    </TableCell>
                    <TableCell className="py-3 align-top text-text-muted">
                      {meta.usage || <EmptyValue />}
                    </TableCell>
                  </tr>
                ))}
              </tbody>
            </Table>
          </Card>
        </Section>
      )}
    </>
  );
}
