-- SQL summarizer fixture

CREATE TABLE users (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    email TEXT UNIQUE
);

CREATE INDEX idx_users_email ON users(email);

CREATE VIEW active_users AS
    SELECT * FROM users WHERE active = 1;

CREATE FUNCTION get_user_count() RETURNS INTEGER
BEGIN
    RETURN (SELECT COUNT(*) FROM users);
END;

-- A comment with a fake declaration: CREATE TABLE fake;
/* block comment: CREATE TABLE also_fake */

ALTER TABLE users ADD COLUMN created_at TIMESTAMP;

DROP TABLE old_table;

INSERT INTO users (name, email) VALUES ('Alice', 'alice@example.com');
