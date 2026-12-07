-- The event log: one partition for each space. See design/data-model#storage.

CREATE TABLE event (
  space     smallint NOT NULL,
  seq       bigint NOT NULL,
  branch    uuid NOT NULL,
  command   uuid,                      -- NULL for join and system events
  type      text NOT NULL,             -- for example record.updated
  thing     uuid,
  word      text,
  payload   jsonb NOT NULL,
  actor     uuid NOT NULL,
  acts_for  uuid,
  origin    text NOT NULL,
  call_id   text,
  at        timestamptz NOT NULL,      -- space.last_at of the transaction
  PRIMARY KEY (space, seq)
) PARTITION BY LIST (space);
CREATE INDEX event_at ON event (space, at);
CREATE INDEX event_branch ON event (space, branch, seq);
CREATE INDEX event_thing ON event (space, thing, seq) WHERE thing IS NOT NULL;

CREATE TRIGGER event_append_only BEFORE UPDATE OR DELETE ON event
  FOR EACH ROW EXECUTE FUNCTION bembel_append_only();

-- Creates the event partition of a space. The runtime role calls it for a
-- new space.
CREATE FUNCTION bembel_event_partition(p_space smallint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM space WHERE id = p_space) THEN
    RAISE EXCEPTION 'no space %', p_space;
  END IF;
  PERFORM pg_advisory_xact_lock(hashtext('bembel.partitions'));
  EXECUTE format(
    'CREATE TABLE IF NOT EXISTS %I PARTITION OF event FOR VALUES IN (%s)',
    'event_s' || p_space, p_space);
END;
$$;
REVOKE ALL ON FUNCTION bembel_event_partition(smallint) FROM PUBLIC;
