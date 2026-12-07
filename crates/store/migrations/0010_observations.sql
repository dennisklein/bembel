-- Observed values. See design/data-model#intended-and-observed-values.

CREATE TABLE observation (
  space        smallint NOT NULL,
  thing        uuid NOT NULL,
  field        text NOT NULL,
  source       text NOT NULL,
  value        jsonb,
  as_of        timestamptz NOT NULL,
  received_at  timestamptz NOT NULL DEFAULT now()
) PARTITION BY RANGE (received_at);   -- one partition per day
CREATE INDEX observation_thing ON observation (space, thing, field, received_at);

CREATE TABLE observed_value (
  space        smallint NOT NULL,
  thing        uuid NOT NULL,
  field        text NOT NULL,
  source       text NOT NULL,
  value        jsonb,
  as_of        timestamptz NOT NULL,
  received_at  timestamptz NOT NULL,
  PRIMARY KEY (space, thing, field, source)
);
CREATE INDEX observed_value_field ON observed_value (space, field);
