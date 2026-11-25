CREATE TABLE IF NOT EXISTS fixture_type_samples (
    id INTEGER PRIMARY KEY,
    unsigned_value BIGINT UNSIGNED NOT NULL,
    exact_value DECIMAL(38,18) NOT NULL,
    binary_value VARBINARY(8),
    local_time DATETIME(6) NOT NULL,
    notes VARCHAR(40)
) ENGINE=InnoDB;
-- Re-running verifies existing rows and never rewrites an intervening edit.
INSERT INTO fixture_type_samples (id, unsigned_value, exact_value, binary_value, local_time, notes)
SELECT 1, 18446744073709551615, 12345678901234567890.123456789012345678,
       UNHEX('00FFAB'), '2024-11-03 01:30:00.123456', NULL
WHERE NOT EXISTS (SELECT 1 FROM fixture_type_samples WHERE id = 1);
INSERT INTO fixture_type_samples (id, unsigned_value, exact_value, binary_value, local_time, notes)
SELECT 2, 9007199254740993, -0.000000000000000001, X'', '2024-11-03 01:30:00.123456', ''
WHERE NOT EXISTS (SELECT 1 FROM fixture_type_samples WHERE id = 2);
