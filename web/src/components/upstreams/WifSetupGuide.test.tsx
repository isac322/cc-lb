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

  test('clears previous identity guidance immediately on switch, aborts in-flight request, and renders new guide once resolved', async () => {
    const signals: AbortSignal[] = [];
    let resolveSecond!: (val: api.WifStage1InspectResponse) => void;
    const secondPromise = new Promise<api.WifStage1InspectResponse>((res) => {
      resolveSecond = res;
    });

    vi.spyOn(api, 'inspectWifStage1')
      .mockImplementationOnce(async (_body, opts) => {
        if (opts?.signal) signals.push(opts.signal);
        return {
          identity_id: 'gke-main',
          provider: 'openai',
          exchange_kind: 'openai_rfc8693',
          compatible: true,
          incompatibility_reason: null,
          recommended_alternative: null,
          console_url:
            'https://platform.openai.com/settings/organization/security/workload-identity-provider',
          console_label: 'Open OpenAI Console',
          probe_ok: false,
          probe_error: 'stage 2 transport failed: token_transport_network',
          issuer_reachability: 'public',
          claims: null,
          default_audience: 'https://api.openai.com/v1',
          requires_custom_audience: false,
          warnings: [],
          registration_steps: [
            {
              title: 'Step 1 · Create Workload Identity Provider',
              action: 'Google OIDC issuer',
              fields: [
                {
                  label: 'OIDC Issuer URL',
                  value: 'https://accounts.google.com',
                  copyable: true,
                  hint: null,
                },
              ],
              note: null,
              cli_label: null,
              cli_command: null,
              cli_expanded_by_default: false,
            },
          ],
        };
      })
      .mockImplementationOnce((_body, opts) => {
        if (opts?.signal) signals.push(opts.signal);
        return secondPromise;
      });

    const onInspectChange = vi.fn();
    const { rerender } = render(
      <WifSetupGuide
        identityId="gke-main"
        provider="openai"
        onInspectChange={onInspectChange}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText('https://accounts.google.com')).toBeTruthy();
    });

    // Switch identity while the second request stays pending: stale GKE guidance
    // must disappear immediately and the previous signal must be aborted.
    rerender(
      <WifSetupGuide
        identityId="azure-mi"
        provider="openai"
        onInspectChange={onInspectChange}
      />,
    );

    expect(screen.queryByText('https://accounts.google.com')).toBeNull();
    expect(
      screen.queryByRole('link', { name: /Open OpenAI Console/ }),
    ).toBeNull();
    expect(signals[0]?.aborted).toBe(true);
    expect(onInspectChange).toHaveBeenLastCalledWith(null);

    resolveSecond({
      identity_id: 'azure-mi',
      provider: 'openai',
      exchange_kind: 'openai_rfc8693',
      compatible: true,
      incompatibility_reason: null,
      recommended_alternative: null,
      console_url:
        'https://platform.openai.com/settings/organization/security/workload-identity-provider',
      console_label: 'Open OpenAI Console',
      probe_ok: false,
      probe_error: 'stage 1 live probe timed out after 1.5s',
      issuer_reachability: 'public',
      claims: null,
      default_audience: 'https://api.openai.com/v1',
      requires_custom_audience: true,
      warnings: [],
      registration_steps: [
        {
          title: 'Step 1 · Create Workload Identity Provider (Azure Entra ID)',
          action: 'Ensure Entra App Registration sets `api://<APP_ID>`:',
          fields: [
            {
              label: 'Audience',
              value: 'api://<AZURE_APP_ID>',
              copyable: true,
              hint: null,
            },
          ],
          note: null,
          cli_label: null,
          cli_command: null,
          cli_expanded_by_default: false,
        },
      ],
    });

    await waitFor(() => {
      expect(
        screen.getByText(
          'Step 1 · Create Workload Identity Provider (Azure Entra ID)',
        ),
      ).toBeTruthy();
    });
    expect(screen.getByText('api://<AZURE_APP_ID>')).toBeTruthy();
  });

  test('renders 3-stage WifPreflightStages as compact pill strip without duplicating failing detail', () => {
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
    expect(screen.getByText('Stage 1 · Workload proof').className).toContain(
      'text-ok',
    );
    expect(
      screen.getByText('Stage 2 · Federation exchange').className,
    ).toContain('text-danger-text');
    expect(
      screen.getByText('Stage 3 · Provider API probe').className,
    ).toContain('text-text-faint');
    expect(screen.getAllByText(/invalid_grant from Stage 2/)).toHaveLength(1);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  test('renders skipped Stage 3 pill cleanly when verdict is ok without Vertex target', () => {
    render(
      <WifPreflightStages
        verdict="ok"
        detail="Stage 1 & Stage 2 succeeded (Stage 3 Vertex probe skipped: Vertex project/location not provided)"
        stages={{
          stage1: {
            status: 'passed',
            detail: 'Acquired Stage 1 proof',
            summary: null,
          },
          stage2: {
            status: 'passed',
            detail: 'Federated upstream token minted',
            summary: null,
          },
          stage3: {
            status: 'skipped',
            detail:
              'Stage 1 & Stage 2 verified (Vertex API probe skipped: Vertex project/location not provided)',
            summary: null,
          },
        }}
      />,
    );
    expect(screen.getByText('Stage 1 · Workload proof').className).toContain(
      'text-ok',
    );
    expect(
      screen.getByText('Stage 3 · Provider API probe').className,
    ).toContain('text-text-faint');
  });

  test('renders unverified Stage 3 pill with warn-text styling and honors targetProvider override', async () => {
    render(
      <WifPreflightStages
        verdict="ok"
        detail="Stage 1 & Stage 2 verified (Stage 3 unverified)"
        stages={{
          stage1: {
            status: 'passed',
            detail: 'Acquired Stage 1 proof',
            summary: null,
          },
          stage2: {
            status: 'passed',
            detail: 'Federated upstream token minted',
            summary: null,
          },
          stage3: {
            status: 'unverified',
            detail: 'Stage 3 probe returned 404',
            summary: 'HTTP 404',
          },
        }}
      />,
    );
    const stage3Pill = screen.getByText('Stage 3 · Provider API probe');
    expect(stage3Pill.className).toContain('text-warn-text');
    expect(screen.getByText(/Stage 3 probe returned 404/)).toBeTruthy();

    const inspectSpy = vi.spyOn(api, 'inspectWifStage1').mockResolvedValueOnce({
      identity_id: 'gke-main',
      provider: 'gemini',
      exchange_kind: 'google_sts',
      compatible: true,
      incompatibility_reason: null,
      recommended_alternative: null,
      console_url:
        'https://console.cloud.google.com/iam-admin/workload-identity-pools',
      console_label: 'Open Google Cloud Console',
      probe_ok: true,
      probe_error: null,
      issuer_reachability: 'public',
      claims: null,
      default_audience: '//iam.googleapis.com/projects/123',
      requires_custom_audience: false,
      warnings: [],
      registration_steps: [],
    });
    render(
      <WifSetupGuide
        identityId="gke-main"
        provider="gemini"
        targetProvider="gemini"
        exchangeKind="google_sts"
      />,
    );
    await waitFor(() => {
      expect(inspectSpy).toHaveBeenCalledWith(
        {
          identity_id: 'gke-main',
          provider: 'gemini',
          exchange_kind: 'google_sts',
        },
        expect.anything(),
      );
    });
  });
});
