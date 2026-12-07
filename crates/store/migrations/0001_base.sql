-- Extensions, shared types and functions. See design/operations#migrations.

CREATE EXTENSION IF NOT EXISTS btree_gist;

-- Bounds are host addresses, inclusive. See design/primitives#network-pack.
CREATE TYPE inetrange AS RANGE (subtype = inet);

-- Only a contract migration raises min_app_version.
CREATE TABLE schema_compat (
  singleton        boolean PRIMARY KEY DEFAULT true CHECK (singleton),
  min_app_version  text NOT NULL
);
INSERT INTO schema_compat (min_app_version) VALUES ('0.1.0');

-- The event log and the audit log only grow.
CREATE FUNCTION bembel_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'table % is append-only', TG_TABLE_NAME
    USING ERRCODE = 'insufficient_privilege';
END;
$$;
