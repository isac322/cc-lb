-- Audio subsets of the aggregate counters beside them, the purpose of a Gemini
-- audio request, and the time to its first model output. NULL means the
-- provider reported nothing; 0 is a reported zero. Historical rows stay NULL.
ALTER TABLE request_events_v1 ADD COLUMN audio_activity TEXT NULL;
ALTER TABLE request_events_v1 ADD COLUMN input_audio_tokens INTEGER NULL;
ALTER TABLE request_events_v1 ADD COLUMN cache_read_audio_tokens INTEGER NULL;
ALTER TABLE request_events_v1 ADD COLUMN tool_use_prompt_audio_tokens INTEGER NULL;
ALTER TABLE request_events_v1 ADD COLUMN output_audio_tokens INTEGER NULL;
ALTER TABLE request_events_v1 ADD COLUMN first_meaningful_output_ms INTEGER NULL;
