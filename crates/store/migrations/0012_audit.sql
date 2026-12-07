-- The audit log: monthly partitions. See design/access#audit-log.

CREATE TABLE audit (
  id          bigint GENERATED ALWAYS AS IDENTITY,
  at          timestamptz NOT NULL DEFAULT clock_timestamp(),  -- commands and joins set space.last_at
  actor       uuid NOT NULL,
  acts_for    uuid,
  origin      text NOT NULL,
  operation   text NOT NULL,             -- registry name, for example branches.join
  space       smallint,
  target      text,
  outcome     text NOT NULL CHECK (outcome IN ('ok', 'denied', 'failed')),
  call_id     text NOT NULL,
  detail      jsonb NOT NULL DEFAULT '{}',
  PRIMARY KEY (id, at)
) PARTITION BY RANGE (at);
CREATE INDEX audit_actor ON audit (actor, at);
CREATE INDEX audit_operation ON audit (operation, at);

CREATE TABLE audit_access (LIKE audit INCLUDING ALL) PARTITION BY RANGE (at);

CREATE TRIGGER audit_append_only BEFORE UPDATE OR DELETE ON audit
  FOR EACH ROW EXECUTE FUNCTION bembel_append_only();
CREATE TRIGGER audit_access_append_only BEFORE UPDATE OR DELETE ON audit_access
  FOR EACH ROW EXECUTE FUNCTION bembel_append_only();

-- Creates the partitions that the next writes need: audit and audit_access
-- for this month and the next, observation for today and the next two days.
-- `bembel migrate up` and the reaper call it.
CREATE FUNCTION bembel_ensure_partitions() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
  month date;
  day   date;
  tbl   text;
BEGIN
  PERFORM pg_advisory_xact_lock(hashtext('bembel.partitions'));
  FOR i IN 0..1 LOOP
    month := (date_trunc('month', now() AT TIME ZONE 'UTC') + make_interval(months => i))::date;
    FOREACH tbl IN ARRAY ARRAY['audit', 'audit_access'] LOOP
      EXECUTE format(
        'CREATE TABLE IF NOT EXISTS %I PARTITION OF %I FOR VALUES FROM (%L) TO (%L)',
        tbl || '_' || to_char(month, 'YYYYMM'), tbl,
        month::timestamp AT TIME ZONE 'UTC',
        (month + interval '1 month')::timestamp AT TIME ZONE 'UTC');
    END LOOP;
  END LOOP;
  FOR i IN 0..2 LOOP
    day := (now() AT TIME ZONE 'UTC')::date + i;
    EXECUTE format(
      'CREATE TABLE IF NOT EXISTS %I PARTITION OF observation FOR VALUES FROM (%L) TO (%L)',
      'observation_' || to_char(day, 'YYYYMMDD'),
      day::timestamp AT TIME ZONE 'UTC',
      (day + 1)::timestamp AT TIME ZONE 'UTC');
  END LOOP;
END;
$$;
REVOKE ALL ON FUNCTION bembel_ensure_partitions() FROM PUBLIC;

-- Drops the partitions whose rows are all older than the retention. It
-- returns the count of dropped partitions.
CREATE FUNCTION bembel_drop_old_partitions(
  p_audit interval, p_audit_access interval, p_observation interval
) RETURNS integer
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
  part        record;
  upper_bound timestamptz;
  retention   interval;
  dropped     integer := 0;
BEGIN
  IF p_audit < interval '1 day' OR p_audit_access < interval '1 day'
     OR p_observation < interval '1 day' THEN
    RAISE EXCEPTION 'a retention is at least 1 day';
  END IF;
  PERFORM pg_advisory_xact_lock(hashtext('bembel.partitions'));
  FOR part IN
    SELECT c.relname AS name, p.relname AS parent
    FROM pg_inherits i
    JOIN pg_class c ON c.oid = i.inhrelid
    JOIN pg_class p ON p.oid = i.inhparent
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = 'public' AND p.relname IN ('audit', 'audit_access', 'observation')
  LOOP
    -- The name ends with the first day of the partition.
    IF part.parent = 'observation' THEN
      upper_bound := (to_date(right(part.name, 8), 'YYYYMMDD') + 1)::timestamp AT TIME ZONE 'UTC';
      retention := p_observation;
    ELSE
      upper_bound := (to_date(right(part.name, 6), 'YYYYMM') + interval '1 month') AT TIME ZONE 'UTC';
      retention := CASE part.parent WHEN 'audit' THEN p_audit ELSE p_audit_access END;
    END IF;
    CONTINUE WHEN upper_bound > now() - retention;
    EXECUTE format('DROP TABLE %I', part.name);
    dropped := dropped + 1;
  END LOOP;
  RETURN dropped;
END;
$$;
REVOKE ALL ON FUNCTION bembel_drop_old_partitions(interval, interval, interval) FROM PUBLIC;
