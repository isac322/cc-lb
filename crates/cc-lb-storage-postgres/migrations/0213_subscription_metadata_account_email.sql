SET LOCAL lock_timeout = '1s';
-- The account this upstream signs in with; members of one organization share
-- its metadata row. NULL until a metadata refresh reads the account, empty from
-- a new sign-in until then.
ALTER TABLE upstream_subscription_metadata_v1 ADD COLUMN account_email TEXT;

-- Finds the other members of an organization. One row per upstream, so the
-- build is short.
CREATE INDEX upstream_subscription_metadata_v1_organization_idx
    ON upstream_subscription_metadata_v1 (organization_uuid);
