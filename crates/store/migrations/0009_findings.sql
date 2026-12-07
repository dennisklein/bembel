-- Findings and tasks. See design/rules#findings-and-tasks.

CREATE TABLE finding (
  space      smallint NOT NULL,
  branch     uuid NOT NULL REFERENCES branch,
  thing      uuid NOT NULL,
  rule       text NOT NULL,          -- team/name@release, or an engine or pack name
  level      text NOT NULL CHECK (level IN ('info', 'warning', 'stop')),
  message    text NOT NULL,
  first_seq  bigint NOT NULL,        -- seq at which it appeared
  PRIMARY KEY (space, branch, thing, rule)
);

CREATE TABLE task (
  id          uuid PRIMARY KEY,
  space       smallint NOT NULL REFERENCES space,
  thing       uuid,
  cause       text NOT NULL,         -- drift, facet.orphan, ref.retired, signal
  dedupe      text,                  -- one open task for each value
  owner_team  uuid NOT NULL REFERENCES team,
  title       text NOT NULL,
  state       text NOT NULL CHECK (state IN ('open', 'done', 'dismissed')),
  due         timestamptz,
  note        text,
  created_at  timestamptz NOT NULL DEFAULT now(),
  closed_at   timestamptz,
  closed_by   uuid
);
CREATE INDEX task_space ON task (space, state);
CREATE UNIQUE INDEX task_dedupe ON task (space, dedupe) WHERE dedupe IS NOT NULL AND state = 'open';

-- The things whose findings a branch other than main computed. For the
-- other things the branch sees the findings of main.
CREATE TABLE finding_scope (
  space   smallint NOT NULL,
  branch  uuid NOT NULL REFERENCES branch,
  thing   uuid NOT NULL,
  PRIMARY KEY (space, branch, thing)
);

-- The last full rule run of each space (worker `rules.full_run`).
CREATE TABLE rule_run (
  space    smallint PRIMARY KEY REFERENCES space,
  full_at  timestamptz NOT NULL,
  seq      bigint NOT NULL
);
