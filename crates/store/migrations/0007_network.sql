-- Tables of the Network pack. See design/primitives#network-pack.

CREATE TABLE net_prefix (
  space    smallint NOT NULL,
  branch   uuid NOT NULL,
  on_main  boolean NOT NULL,
  thing    uuid NOT NULL,
  vrf      uuid NOT NULL,
  cidr     cidr NOT NULL,
  role     text NOT NULL CHECK (role IN ('container', 'subnet')),
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, thing)
);
CREATE UNIQUE INDEX net_prefix_unique ON net_prefix (vrf, cidr) WHERE on_main AND NOT deleted;
CREATE INDEX net_prefix_tree ON net_prefix USING gist (vrf, cidr inet_ops);  -- parent at read time with >>

CREATE TABLE net_span (                -- spans of network pools: addresses, child prefixes, holds
  space    smallint NOT NULL,
  branch   uuid NOT NULL,
  on_main  boolean NOT NULL,
  pool     uuid NOT NULL,              -- the subnet or the is-pool container
  span     inetrange NOT NULL,
  holder   uuid,
  hold     uuid,
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, pool, span),
  CHECK ((holder IS NULL) <> (hold IS NULL)),
  CHECK (family(lower(span)) = family(upper(span)))
);
ALTER TABLE net_span ADD CONSTRAINT net_span_no_overlap
  EXCLUDE USING gist (pool WITH =, span WITH &&) WHERE (on_main AND NOT deleted);
CREATE INDEX net_span_holder ON net_span (holder) WHERE holder IS NOT NULL;
CREATE INDEX net_span_hold ON net_span (hold) WHERE hold IS NOT NULL;

CREATE TABLE net_address (
  space    smallint NOT NULL,
  branch   uuid NOT NULL,
  on_main  boolean NOT NULL,
  thing    uuid NOT NULL,
  vrf      uuid NOT NULL,
  subnet   uuid NOT NULL,
  ip       inet NOT NULL CHECK (masklen(ip) = CASE family(ip) WHEN 4 THEN 32 ELSE 128 END),
  status   text NOT NULL CHECK (status IN ('allocated', 'reserved', 'deprecated')),
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, thing)
);
CREATE UNIQUE INDEX net_address_unique ON net_address (vrf, ip) WHERE on_main AND NOT deleted;
CREATE INDEX net_address_subnet ON net_address (subnet);

CREATE TABLE net_range (
  space    smallint NOT NULL,
  branch   uuid NOT NULL,
  on_main  boolean NOT NULL,
  thing    uuid NOT NULL,
  subnet   uuid NOT NULL,
  span     inetrange NOT NULL,
  purpose  text NOT NULL,
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, thing),
  CONSTRAINT net_range_no_overlap
    EXCLUDE USING gist (subnet WITH =, span WITH &&) WHERE (on_main AND NOT deleted)
);

-- `kea-id` of DHCP scopes: unique in the landscape, never reused.
CREATE SEQUENCE net_kea_id AS bigint MINVALUE 1 MAXVALUE 4294967294 NO CYCLE;
