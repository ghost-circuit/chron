ALTER TABLE projects ADD COLUMN color TEXT
CHECK (color IS NULL OR color IN ('sage', 'blue', 'amber', 'plum'));
