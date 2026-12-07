-- Tables of the pool and graph primitives. See design/primitives#physical-pack.
-- Main rows have on_main = true. Branch rows hold only changes.

CREATE TABLE pool_span (              -- generic integer pools; rack units use it
  space     smallint NOT NULL,
  branch    uuid NOT NULL,
  on_main   boolean NOT NULL,
  pool      uuid NOT NULL,              -- pool thing, for example a rack
  pool_name text NOT NULL DEFAULT '',   -- named pool, for example 'front'
  span      int8range NOT NULL,
  holder    uuid,                       -- the thing that holds the span
  hold      uuid,                       -- set for a hold
  deleted   boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, pool, pool_name, span),
  CHECK ((holder IS NULL) <> (hold IS NULL)),
  CHECK (NOT isempty(span))
);
ALTER TABLE pool_span ADD CONSTRAINT pool_span_no_overlap
  EXCLUDE USING gist (pool WITH =, pool_name WITH =, span WITH &&) WHERE (on_main AND NOT deleted);
CREATE INDEX pool_span_holder ON pool_span (holder) WHERE holder IS NOT NULL;
CREATE INDEX pool_span_hold ON pool_span (hold) WHERE hold IS NOT NULL;

CREATE TABLE edge_end (               -- graph ends with max = 1
  space     smallint NOT NULL,
  branch    uuid NOT NULL,
  on_main   boolean NOT NULL,
  edge_kind text NOT NULL,
  endpoint  uuid NOT NULL,
  edge      uuid NOT NULL,
  deleted   boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, edge, endpoint)
);
CREATE UNIQUE INDEX edge_end_single ON edge_end (space, edge_kind, endpoint) WHERE on_main AND NOT deleted;

CREATE TABLE hold_span (              -- the span of a hold, in the form of its pool
  hold  uuid PRIMARY KEY,             -- hold.id; 0008 creates the hold table
  span  jsonb NOT NULL
);
