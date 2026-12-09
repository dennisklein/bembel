-- Pushes of export builds: data bag items to a Chef server, merge
-- requests to a forge. One row per target: the last build that the
-- pusher worked on.

ALTER TABLE export_target DROP CONSTRAINT export_target_kind_check;
ALTER TABLE export_target ADD CONSTRAINT export_target_kind_check
  CHECK (kind IN ('bind', 'kea-dhcp4', 'kea-dhcp6', 'git', 'chef-data-bag'));

CREATE TABLE export_push (
  space       smallint NOT NULL,
  target      text NOT NULL,
  build       uuid NOT NULL REFERENCES export_build ON DELETE CASCADE,
  state       text NOT NULL CHECK (state IN ('pending', 'pushed', 'merged', 'failed')),
  attempts    integer NOT NULL DEFAULT 0,
  next_at     timestamptz NOT NULL DEFAULT now(),
  error       text,
  detail      jsonb NOT NULL DEFAULT '{}',  -- forge: branch, number, url, head, merge commit
  updated_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (space, target),
  FOREIGN KEY (space, target) REFERENCES export_target ON DELETE CASCADE
);
