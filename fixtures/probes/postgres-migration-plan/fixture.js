const migrationExample = {
  "captures": {
    "ref": {
      "label": "Development",
      "db": "orders_dev",
      "schema": "dispatch",
      "role": "ds_reader",
      "revision": 5,
      "connectionId": "local-orders-development",
      "number": 5,
      "time": "16:10",
      "receiptId": "synthetic-ref-5",
      "fingerprint": "240dd5ca9c1ba6245d30d0f8908f2ebb6d886d1e4a7f98236dcb423eb90ee10f",
      "coverage": "Captured scope"
    },
    "same": {
      "label": "Staging",
      "db": "orders_staging",
      "schema": "dispatch",
      "role": "ds_reader",
      "revision": 3,
      "connectionId": "local-orders-staging",
      "number": 2,
      "time": "16:12",
      "receiptId": "synthetic-same-2",
      "fingerprint": "240dd5ca9c1ba6245d30d0f8908f2ebb6d886d1e4a7f98236dcb423eb90ee10f",
      "coverage": "Captured scope"
    },
    "target": {
      "label": "Staging",
      "db": "orders_staging",
      "schema": "dispatch",
      "role": "ds_reader",
      "revision": 3,
      "connectionId": "local-orders-staging",
      "number": 3,
      "time": "16:18",
      "receiptId": "synthetic-target-3",
      "fingerprint": "ef9aec4212398e2715fdc38714c1887bb353b4956b67a2f823c45dd55ce86f85",
      "coverage": "Captured scope"
    },
    "limited": {
      "label": "Staging",
      "db": "orders_staging",
      "schema": "dispatch",
      "role": "ds_limited",
      "revision": 3,
      "connectionId": "local-orders-staging",
      "number": 1,
      "time": "16:22",
      "receiptId": "synthetic-limited-1",
      "fingerprint": "f25d842cd80b65839784c9dbd01c619d591fc6eb6379a3272c4d1aa30e2c296e",
      "coverage": "Limited"
    },
    "newer": {
      "label": "Staging",
      "db": "orders_staging",
      "schema": "dispatch",
      "role": "ds_reader",
      "revision": 3,
      "connectionId": "local-orders-staging",
      "number": 4,
      "time": "16:27",
      "receiptId": "synthetic-newer-4",
      "fingerprint": "549385e7832129f6e46ea57cf31b3eab4be4ed3ebadda5fa1e0d0ffe9dcc6339",
      "coverage": "Captured scope"
    },
    "deferred": {
      "label": "Staging",
      "db": "orders_staging",
      "schema": "dispatch",
      "role": "ds_reader",
      "revision": 3,
      "connectionId": "local-orders-staging",
      "number": 5,
      "time": "16:40",
      "receiptId": "synthetic-deferred-5",
      "fingerprint": "3db446ec7dabd59bfe1a7666301cd63ed218d890160764e0caed7f771d2fa5fd",
      "coverage": "Captured scope"
    }
  },
  "steps": [
    {
      "table": "Order Lines",
      "section": "columns",
      "name": "packing_slot",
      "sides": [
        [
          "smallint",
          true,
          null
        ],
        null
      ],
      "sql": "ALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ADD COLUMN \"packing_slot\" pg_catalog.int2;"
    },
    {
      "table": "Order Lines",
      "section": "indexes",
      "name": "Packing slot lookup",
      "sides": [
        [
          "CREATE INDEX \"Packing slot lookup\" ON dispatch.\"Order Lines\" USING btree (packing_slot)"
        ],
        null
      ],
      "sql": "CREATE INDEX \"Packing slot lookup\"\n  ON \"dispatch\".\"Order Lines\" USING btree (\"packing_slot\");"
    },
    {
      "table": "Order Lines",
      "section": "columns",
      "name": "quantity",
      "sides": [
        [
          "integer",
          false,
          "1"
        ],
        [
          "integer",
          false,
          "2"
        ]
      ],
      "sql": "ALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ALTER COLUMN \"quantity\" SET DEFAULT 1;"
    }
  ],
  "omissions": [
    {
      "table": "Order Lines",
      "section": "indexes",
      "name": "Line price lookup",
      "sides": [
        [
          "CREATE INDEX \"Line price lookup\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Unit Price\" DESC)"
        ],
        [
          "CREATE INDEX \"Line price lookup\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Unit Price\")"
        ]
      ]
    },
    {
      "table": "shipments",
      "section": "keys",
      "name": "shipments_order_id_line_no_fkey",
      "sides": [
        [
          "Foreign key",
          "FOREIGN KEY (order_id, line_no) REFERENCES dispatch.\"Order Lines\"(\"Order ID\", \"Line No\")"
        ],
        [
          "Foreign key",
          "FOREIGN KEY (order_id, line_no) REFERENCES dispatch.\"Order Lines\"(\"Order ID\", \"Line No\") ON DELETE CASCADE"
        ]
      ]
    },
    {
      "table": "Order Lines",
      "section": "columns",
      "name": "tracking_note",
      "sides": [
        null,
        [
          "text",
          true,
          null
        ]
      ]
    },
    {
      "table": "delivery_zones",
      "section": "table",
      "name": "delivery_zones",
      "sides": [
        null,
        {
          "keys": [
            [
              "delivery_zones_pkey",
              "Primary key",
              "PRIMARY KEY (zone_id)"
            ]
          ],
          "name": "delivery_zones",
          "columns": [
            [
              "zone_id",
              "smallint",
              false,
              null
            ]
          ],
          "indexes": [
            [
              "delivery_zones_pkey",
              "CREATE UNIQUE INDEX delivery_zones_pkey ON dispatch.delivery_zones USING btree (zone_id)"
            ]
          ]
        }
      ]
    },
    {
      "table": "package_tags",
      "section": "table",
      "name": "package_tags",
      "sides": [
        {
          "keys": [
            [
              "package_tags_pkey",
              "Primary key",
              "PRIMARY KEY (label)"
            ]
          ],
          "name": "package_tags",
          "columns": [
            [
              "label",
              "text",
              false,
              null
            ]
          ],
          "indexes": [
            [
              "package_tags_pkey",
              "CREATE UNIQUE INDEX package_tags_pkey ON dispatch.package_tags USING btree (label)"
            ]
          ]
        },
        null
      ]
    }
  ],
  "fullSql": "BEGIN;\n\nALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ADD COLUMN \"packing_slot\" pg_catalog.int2;\n\nCREATE INDEX \"Packing slot lookup\"\n  ON \"dispatch\".\"Order Lines\" USING btree (\"packing_slot\");\n\nALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ALTER COLUMN \"quantity\" SET DEFAULT 1;\n\nCOMMIT;"
};
