import { cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, test, vi } from 'vitest';
import * as api from '../../lib/api';
import { WifPreflightStages, WifSetupGuide } from './WifSetupGuide';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('WifSetupGuide & WifPreflightStages', () => {
  test('auto-expands CLI block for private cluster and ignores stale out-of-order responses', async () => {
    let resolveFirst!: (val: api.WifStage1InspectResponse) => void;
    const firstPromise = new Promise<api.WifStage1InspectResponse>((res) => {
      resolveFirst = res;
    });

    const spy = vi
      .spyOn(api, 'inspectWifStage1')
      .mockReturnValueOnce(firstPromise)
      .mockResolvedValueOnce({
        identity_id: 'k8s-private',
        provider: 'anthropic',
        exchange_kind: 'anthropic_rfc7523',
        compatible: true,
        incompatibility_reason: null,
        recommended_alternative: null,
        console_url: 'https://platform.claude.com/keys/workload-identity',
        console_label: 'Open Claude Console',
        probe_ok: true,
        probe_error: null,
        issuer_reachability: 'private',
        claims: null,
        default_audience: 'https://api.anthropic.com',
        requires_custom_audience: false,
        warnings: ['Private issuer requires inline JWKS keys.'],
        registration_steps: [
          {
            title: 'Step 1 · Issuer (Custom OIDC · Inline keys)',
            action: 'Paste cluster JWKS JSON:',
            fields: [
              {
                label: 'Issuer URL',
                value: 'https://kubernetes.default.svc.cluster.local',
                copyable: true,
                hint: null,
              },
            ],
            note: null,
            cli_label: 'Fetch cluster OIDC issuer & inline JWKS',
            cli_command: 'kubectl get --raw /openid/v1/jwks',
            cli_expanded_by_default: true,
          },
        ],
      });

    const { rerender } = render(
      <WifSetupGuide identityId="k8s-public" provider="anthropic" />,
    );
    rerender(<WifSetupGuide identityId="k8s-private" provider="anthropic" />);

    await waitFor(() => {
      expect(
        screen.getByText(/Step 1 · Issuer \(Custom OIDC · Inline keys\)/),
      ).toBeTruthy();
    });
    expect(screen.getByText('kubectl get --raw /openid/v1/jwks')).toBeTruthy();

    // Resolve the stale first request and verify it does NOT overwrite k8s-private.
    resolveFirst({
      identity_id: 'k8s-public',
      provider: 'anthropic',
      exchange_kind: 'anthropic_rfc7523',
      compatible: true,
      incompatibility_reason: null,
      recommended_alternative: null,
      console_url: 'https://platform.claude.com/keys/workload-identity',
      console_label: 'Open Claude Console',
      probe_ok: true,
      probe_error: null,
      issuer_reachability: 'public',
      claims: null,
      default_audience: 'https://api.anthropic.com',
      requires_custom_audience: false,
      warnings: [],
      registration_steps: [
        {
          title: 'STALE SHOULD NOT APPEAR',
          action: 'stale',
          fields: [],
          note: null,
          cli_label: null,
          cli_command: null,
          cli_expanded_by_default: false,
        },
      ],
    });
    await Promise.resolve();
    expect(screen.queryByText('STALE SHOULD NOT APPEAR')).toBeNull();
    expect(spy).toHaveBeenCalledTimes(2);
  });

  test('renders incompatibility notice when identity cannot target provider', async () => {
    vi.spyOn(api, 'inspectWifStage1').mockResolvedValueOnce({
      identity_id: 'aws-sts',
      provider: 'openai',
      exchange_kind: 'openai_rfc8693',
      compatible: false,
      incompatibility_reason:
        'OpenAI explicitly rejects SigV4-signed requests and AWS STS temporary credentials.',
      recommended_alternative: 'Use EKS k8s_token_request or rotated file JWT.',
      console_url:
        'https://platform.openai.com/settings/organization/security/workload-identity-provider',
      console_label: 'Open OpenAI Console',
      probe_ok: false,
      probe_error: null,
      issuer_reachability: 'unknown',
      claims: null,
      default_audience: 'https://api.openai.com/v1',
      requires_custom_audience: false,
      warnings: [],
      registration_steps: [],
    });

    const onInspectChange = vi.fn();
    render(
      <WifSetupGuide
        identityId="aws-sts"
        provider="openai"
        onInspectChange={onInspectChange}
      />,
    );
    await waitFor(() => {
      expect(screen.getByRole('alert').textContent).toContain('OpenAI');
    });
    expect(onInspectChange).toHaveBeenLastCalledWith(
      expect.objectContaining({ compatible: false }),
    );
  });

  test('renders 3-stage WifPreflightStages with pass, fail, and skip badges', () => {
    render(
      <WifPreflightStages
        verdict="failed"
        detail="invalid_grant from Stage 2"
        stages={{
          stage1: {
            status: 'passed',
            detail: 'Acquired Stage 1 proof',
            summary: 'iss: https://accounts.google.com',
          },
          stage2: {
            status: 'failed',
            detail: 'invalid_grant from Stage 2',
            summary: null,
          },
          stage3: {
            status: 'skipped',
            detail: 'Skipped after Stage 2 failure',
            summary: null,
          },
        }}
      />,
    );
    expect(screen.getByText('PASS')).toBeTruthy();
    expect(screen.getByText('FAIL')).toBeTruthy();
    expect(screen.getByText('SKIP')).toBeTruthy();
    expect(screen.getByRole('alert').textContent).toContain('invalid_grant');
  });
});
