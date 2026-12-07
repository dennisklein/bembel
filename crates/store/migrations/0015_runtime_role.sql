-- Rights of the runtime role. See design/operations#cloudnativepg-cluster.
-- `bembel migrate up` calls the function after each run when the role exists.

CREATE FUNCTION bembel_grant_runtime(p_role name) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
  part text;
BEGIN
  EXECUTE format('GRANT USAGE ON SCHEMA public TO %I', p_role);
  EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO %I', p_role);
  EXECUTE format('GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO %I', p_role);
  -- The logs only grow: read and insert.
  EXECUTE format('REVOKE UPDATE, DELETE ON event, audit, audit_access FROM %I', p_role);
  FOR part IN
    SELECT c.relname FROM pg_inherits i
    JOIN pg_class c ON c.oid = i.inhrelid
    JOIN pg_class p ON p.oid = i.inhparent
    WHERE p.relname IN ('event', 'audit', 'audit_access')
  LOOP
    EXECUTE format('REVOKE UPDATE, DELETE ON %I FROM %I', part, p_role);
  END LOOP;
  -- The schema version is for the owner role.
  EXECUTE format('REVOKE INSERT, UPDATE, DELETE ON schema_compat FROM %I', p_role);
  IF to_regclass('public._sqlx_migrations') IS NOT NULL THEN
    EXECUTE format('REVOKE INSERT, UPDATE, DELETE ON _sqlx_migrations FROM %I', p_role);
  END IF;
  -- Partition DDL runs through the functions of the owner.
  EXECUTE format('GRANT EXECUTE ON FUNCTION bembel_event_partition(smallint) TO %I', p_role);
  EXECUTE format('GRANT EXECUTE ON FUNCTION bembel_ensure_partitions() TO %I', p_role);
  EXECUTE format(
    'GRANT EXECUTE ON FUNCTION bembel_drop_old_partitions(interval, interval, interval) TO %I', p_role);
END;
$$;
REVOKE ALL ON FUNCTION bembel_grant_runtime(name) FROM PUBLIC;
