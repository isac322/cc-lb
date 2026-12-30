SET LOCAL lock_timeout = '1s';

-- Widen the kind check for Gemini interactions. Every existing row already
-- satisfies the narrower check this replaces, so the new constraint is added
-- NOT VALID: new and updated rows are checked, and no table scan runs while
-- startup migrations hold the advisory lock.
ALTER TABLE upstream_affinity_v1
    DROP CONSTRAINT IF EXISTS upstream_affinity_v1_kind_check;

ALTER TABLE upstream_affinity_v1
    ADD CONSTRAINT upstream_affinity_v1_kind_check
    CHECK (
        kind IN (
            'anthropic_web_search_encrypted_content',
            'anthropic_file_id',
            'anthropic_container_id',
            'openai_response_id',
            'openai_conversation_id',
            'openai_realtime_call',
            'gemini_cached_content',
            'gemini_live_handle',
            'gemini_file_id',
            'gemini_voice',
            'gemini_interaction_id',
            'xai_video_request',
            'muse_file_id',
            'muse_container_id',
            'muse_video_id',
            'muse_3d_job_id'
        )
    ) NOT VALID;
