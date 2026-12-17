import { cleanup, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, test } from 'vitest';
import type { UpstreamKind } from '../../lib/api';
import {
  buildWifConfig,
  initialWifDraft,
  WifConfigForm,
  type WifFormDraft,
} from './WifConfigForm';

afterEach(() => {
  cleanup();
});

function Harness({ kind }: { kind: UpstreamKind }) {
  const [draft, setDraft] = useState<WifFormDraft>(() => initialWifDraft(kind));
  return <WifConfigForm kind={kind} draft={draft} onChange={setDraft} />;
}

describe('WifConfigForm', () => {
  test('renders Anthropic RFC 7523 fields and builds valid config', () => {
    const draft = initialWifDraft('anthropic_api_key');
    draft.filePath = '/var/run/secrets/wif/token';
    draft.anthropicFederationRuleId = 'fdrl_123';
    draft.anthropicOrganizationId = 'org_456';
    draft.anthropicServiceAccountId = 'svac_789';

    const built = buildWifConfig(draft);
    expect(built.ok).toBe(true);
    if (built.ok) {
      expect(built.config.subject_source).toEqual({
        kind: 'file',
        path: '/var/run/secrets/wif/token',
      });
      expect(built.config.exchange.kind).toBe('anthropic_rfc7523');
    }

    render(<Harness kind="anthropic_api_key" />);
    expect(screen.getByLabelText('Federation rule ID')).toBeTruthy();
    expect(screen.getByLabelText('Organization ID')).toBeTruthy();
    expect(screen.getByLabelText('Service account ID')).toBeTruthy();
  });

  test('renders OpenAI RFC 8693 fields when kind is openai_api_key', () => {
    render(<Harness kind="openai_api_key" />);
    expect(screen.getByLabelText('Identity provider ID')).toBeTruthy();
    expect(screen.getByLabelText('Subject token type')).toBeTruthy();

    const draft = initialWifDraft('openai_api_key');
    draft.subjectKind = 'k8s_token_request';
    draft.k8sNamespace = 'prod';
    draft.k8sServiceAccount = 'cc-lb';
    draft.openaiIdentityProviderId = 'idp_1';
    draft.openaiServiceAccountId = 'sa_2';

    const built = buildWifConfig(draft);
    expect(built.ok).toBe(true);
    if (built.ok) {
      expect(built.config.subject_source.kind).toBe('k8s_token_request');
      expect(built.config.exchange.kind).toBe('openai_rfc8693');
    }
  });

  test('rejects relative token file paths and google_direct_metadata without gcp_metadata', () => {
    const fileDraft = initialWifDraft('anthropic_api_key');
    fileDraft.filePath = 'relative/token';
    fileDraft.anthropicFederationRuleId = 'fdrl_1';
    fileDraft.anthropicOrganizationId = 'org_1';
    fileDraft.anthropicServiceAccountId = 'svac_1';
    expect(buildWifConfig(fileDraft)).toEqual({
      ok: false,
      error: 'Token file path must be absolute.',
    });

    const gcpDraft = initialWifDraft('vertex_credential');
    gcpDraft.filePath = '/var/run/token';
    gcpDraft.exchangeKind = 'google_direct_metadata';
    expect(buildWifConfig(gcpDraft).ok).toBe(false);

    gcpDraft.subjectKind = 'gcp_metadata';
    const okGcp = buildWifConfig(gcpDraft);
    expect(okGcp.ok).toBe(true);
  });
});
