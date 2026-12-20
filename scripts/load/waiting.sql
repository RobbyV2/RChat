-- Add pending members to a fresh load-test instance after seed.sql.
\set ON_ERROR_STOP on
BEGIN;
INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key)
SELECT 'w' || lpad(i::text, 5, '0'), 'Waiting ' || i,
       (SELECT password_hash FROM users WHERE username = 'pwref'), 'text', 'identicon', 1700000000 + i,
       translate('w' || lpad(i::text, 5, '0'), '01', 'ol')
FROM generate_series(0, 9999) i;
INSERT INTO members(server, username, is_admin, joined_at, gate)
SELECT 'big', 'w' || lpad(i::text, 5, '0'), 0, 1700000000 + i / 200, 1
FROM generate_series(0, 9999) i;
UPDATE servers SET member_count = (SELECT COUNT(*) FROM members WHERE server = 'big') WHERE name = 'big';
COMMIT;
ANALYZE members;
