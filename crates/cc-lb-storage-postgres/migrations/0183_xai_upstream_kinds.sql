ALTER TABLE upstream_spec_v1 DROP CONSTRAINT upstream_spec_v1_kind_check;
ALTER TABLE upstream_spec_v1 ADD CONSTRAINT upstream_spec_v1_kind_check CHECK (kind IN ('anthropic_api_key','anthropic_oauth','openai_api_key','openai_oauth','gemini_api_key','gemini_oauth','vertex_api_key','vertex_credential','xai_api_key','xai_oauth'));
