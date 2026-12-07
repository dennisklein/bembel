-- The holder whose `pool.release` with `grace` made a grace hold. See
-- design/branch-and-join#holds. A branch hold with a holder and
-- `expires_at` waits for the join of its branch.
ALTER TABLE hold ADD COLUMN holder uuid;
