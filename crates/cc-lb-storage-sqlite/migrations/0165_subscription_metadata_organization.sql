-- Finds the other members of an organization. Queries must repeat this exact
-- expression to use the index.
CREATE INDEX upstream_subscription_metadata_v1_organization_idx
    ON upstream_subscription_metadata_v1 (
        CASE WHEN json_valid(payload) THEN payload ->> '$.organization_uuid' END
    );
