import type { WifConfig } from '../../lib/api';

export interface MachineId {
  label: string;
  value: string;
}

/** How a workload identity is exchanged, and the IDs that name it. */
export function exchangeSummary(wif: WifConfig): {
  method: string;
  audience: string;
  ids: MachineId[];
} {
  const ex = wif.exchange;
  const override = wif.audience_override;
  switch (ex.kind) {
    case 'anthropic_rfc7523': {
      const ids: MachineId[] = [
        { label: 'Federation rule ID', value: ex.federation_rule_id },
        { label: 'Organization ID', value: ex.organization_id },
        { label: 'Service account ID', value: ex.service_account_id },
      ];
      return {
        method: 'Anthropic federation',
        audience:
          override ?? ex.expected_audience ?? 'https://api.anthropic.com',
        ids,
      };
    }
    case 'openai_rfc8693':
      return {
        method: 'OpenAI token exchange',
        audience:
          override ?? ex.expected_audience ?? 'https://api.openai.com/v1',
        ids: [
          { label: 'Identity provider ID', value: ex.identity_provider_id },
          { label: 'Service account ID', value: ex.service_account_id },
        ],
      };
    case 'google_sts': {
      const ids: MachineId[] = [
        {
          label: 'Workload Identity Provider',
          value: ex.workload_identity_provider,
        },
      ];
      if (ex.service_account_email) {
        ids.push({
          label: 'Service account email',
          value: ex.service_account_email,
        });
      }
      return {
        method: 'Google Cloud token exchange (STS)',
        audience:
          override ??
          ex.expected_audience ??
          'Automatic, from the workload identity provider',
        ids,
      };
    }
    case 'google_direct_metadata':
      return {
        method: 'Google metadata token, used directly',
        audience: 'Not used with a direct token',
        ids: ex.service_account
          ? [{ label: 'Service account', value: ex.service_account }]
          : [],
      };
  }
}
