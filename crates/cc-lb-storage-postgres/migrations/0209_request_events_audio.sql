-- Audio subsets of the aggregate counters beside them, the purpose of a Gemini
-- audio request, and the time to its first model output. NULL means the
-- provider reported nothing; 0 is a reported zero. Historical rows stay NULL.
-- Nullable columns without defaults change only the catalog, not the rows.
ALTER TABLE request_events_v1
    ADD COLUMN IF NOT EXISTS audio_activity TEXT NULL,
    ADD COLUMN IF NOT EXISTS input_audio_tokens BIGINT NULL,
    ADD COLUMN IF NOT EXISTS cache_read_audio_tokens BIGINT NULL,
    ADD COLUMN IF NOT EXISTS tool_use_prompt_audio_tokens BIGINT NULL,
    ADD COLUMN IF NOT EXISTS output_audio_tokens BIGINT NULL,
    ADD COLUMN IF NOT EXISTS first_meaningful_output_ms BIGINT NULL;
