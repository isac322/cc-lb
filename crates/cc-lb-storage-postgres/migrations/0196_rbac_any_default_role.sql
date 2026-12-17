-- Allow any live role (builtin or custom) to be selected as the default role
-- for newly enrolled human identities, removing the builtin:viewer-only CHECK.
DO $$
DECLARE
    constraint_name TEXT;
BEGIN
    FOR constraint_name IN
        SELECT conname
        FROM pg_constraint
        WHERE conrelid = 'rbac_settings'::regclass
          AND contype = 'c'
          AND pg_get_constraintdef(oid) LIKE '%builtin:viewer%'
    LOOP
        EXECUTE format('ALTER TABLE rbac_settings DROP CONSTRAINT %I', constraint_name);
    END LOOP;
END $$;
