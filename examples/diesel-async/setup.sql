-- Explicit, idempotent bootstrap for a dedicated example database.
BEGIN;
CREATE TABLE IF NOT EXISTS teams (
    tenant_id INTEGER NOT NULL,
    id INTEGER NOT NULL CHECK (id > 0),
    name TEXT NOT NULL,
    PRIMARY KEY (tenant_id, id)
);
CREATE TABLE IF NOT EXISTS people (
    tenant_id INTEGER NOT NULL,
    id INTEGER NOT NULL CHECK (id > 0),
    name TEXT NOT NULL,
    email TEXT NOT NULL,
    team_id INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, team_id) REFERENCES teams (tenant_id, id)
);
INSERT INTO teams (tenant_id, id, name) VALUES
    (1, 1, 'Research'), (1, 2, 'Flight'), (2, 1, 'Other team')
ON CONFLICT DO NOTHING;
INSERT INTO people (tenant_id, id, name, email, team_id) VALUES
    (1, 1, 'Ada', 'ada@example.test', 1),
    (1, 2, 'Grace', 'grace@example.test', 1),
    (1, 3, 'Margaret', 'margaret@example.test', 2),
    (1, 10, 'Katherine', 'katherine@example.test', 2),
    (2, 1, 'Other person', 'other@example.test', 1)
ON CONFLICT DO NOTHING;
COMMIT;
