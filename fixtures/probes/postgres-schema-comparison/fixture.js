const catalogExamples = {
  "dev": {
    "fingerprint": "51dc6a32f45174f67c49610f42bba598ad57b952b3393c005c579b2fbe470f5f",
    "content": {
      "schema": "dispatch",
      "tables": [
        {
          "keys": [
            [
              "Order Lines_Order ID_fkey",
              "Foreign key",
              "FOREIGN KEY (\"Order ID\") REFERENCES dispatch.orders(id)"
            ],
            [
              "Order Lines_pkey",
              "Primary key",
              "PRIMARY KEY (\"Order ID\", \"Line No\")"
            ]
          ],
          "name": "Order Lines",
          "columns": [
            [
              "Order ID",
              "bigint",
              false,
              null
            ],
            [
              "Line No",
              "smallint",
              false,
              null
            ],
            [
              "quantity",
              "integer",
              false,
              "1"
            ],
            [
              "Unit Price",
              "numeric(18,2)",
              false,
              "0.00"
            ],
            [
              "packing_slot",
              "text",
              true,
              null
            ]
          ],
          "indexes": [
            [
              "Line price lookup",
              "CREATE INDEX \"Line price lookup\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Unit Price\" DESC)"
            ],
            [
              "Order Lines_pkey",
              "CREATE UNIQUE INDEX \"Order Lines_pkey\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Line No\")"
            ]
          ]
        },
        {
          "keys": [
            [
              "orders_pkey",
              "Primary key",
              "PRIMARY KEY (id)"
            ]
          ],
          "name": "orders",
          "columns": [
            [
              "id",
              "bigint",
              false,
              null
            ]
          ],
          "indexes": [
            [
              "orders_pkey",
              "CREATE UNIQUE INDEX orders_pkey ON dispatch.orders USING btree (id)"
            ]
          ]
        },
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
        {
          "keys": [
            [
              "shipments_order_id_line_no_fkey",
              "Foreign key",
              "FOREIGN KEY (order_id, line_no) REFERENCES dispatch.\"Order Lines\"(\"Order ID\", \"Line No\")"
            ],
            [
              "shipments_pkey",
              "Primary key",
              "PRIMARY KEY (id)"
            ]
          ],
          "name": "shipments",
          "columns": [
            [
              "id",
              "bigint",
              false,
              null
            ],
            [
              "order_id",
              "bigint",
              true,
              null
            ],
            [
              "line_no",
              "smallint",
              true,
              null
            ]
          ],
          "indexes": [
            [
              "shipments_pkey",
              "CREATE UNIQUE INDEX shipments_pkey ON dispatch.shipments USING btree (id)"
            ]
          ]
        }
      ],
      "coverage": "Captured scope",
      "formatVersion": 1
    }
  },
  "same": {
    "fingerprint": "51dc6a32f45174f67c49610f42bba598ad57b952b3393c005c579b2fbe470f5f",
    "content": {
      "schema": "dispatch",
      "tables": [
        {
          "keys": [
            [
              "Order Lines_Order ID_fkey",
              "Foreign key",
              "FOREIGN KEY (\"Order ID\") REFERENCES dispatch.orders(id)"
            ],
            [
              "Order Lines_pkey",
              "Primary key",
              "PRIMARY KEY (\"Order ID\", \"Line No\")"
            ]
          ],
          "name": "Order Lines",
          "columns": [
            [
              "Order ID",
              "bigint",
              false,
              null
            ],
            [
              "Line No",
              "smallint",
              false,
              null
            ],
            [
              "quantity",
              "integer",
              false,
              "1"
            ],
            [
              "Unit Price",
              "numeric(18,2)",
              false,
              "0.00"
            ],
            [
              "packing_slot",
              "text",
              true,
              null
            ]
          ],
          "indexes": [
            [
              "Line price lookup",
              "CREATE INDEX \"Line price lookup\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Unit Price\" DESC)"
            ],
            [
              "Order Lines_pkey",
              "CREATE UNIQUE INDEX \"Order Lines_pkey\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Line No\")"
            ]
          ]
        },
        {
          "keys": [
            [
              "orders_pkey",
              "Primary key",
              "PRIMARY KEY (id)"
            ]
          ],
          "name": "orders",
          "columns": [
            [
              "id",
              "bigint",
              false,
              null
            ]
          ],
          "indexes": [
            [
              "orders_pkey",
              "CREATE UNIQUE INDEX orders_pkey ON dispatch.orders USING btree (id)"
            ]
          ]
        },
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
        {
          "keys": [
            [
              "shipments_order_id_line_no_fkey",
              "Foreign key",
              "FOREIGN KEY (order_id, line_no) REFERENCES dispatch.\"Order Lines\"(\"Order ID\", \"Line No\")"
            ],
            [
              "shipments_pkey",
              "Primary key",
              "PRIMARY KEY (id)"
            ]
          ],
          "name": "shipments",
          "columns": [
            [
              "id",
              "bigint",
              false,
              null
            ],
            [
              "order_id",
              "bigint",
              true,
              null
            ],
            [
              "line_no",
              "smallint",
              true,
              null
            ]
          ],
          "indexes": [
            [
              "shipments_pkey",
              "CREATE UNIQUE INDEX shipments_pkey ON dispatch.shipments USING btree (id)"
            ]
          ]
        }
      ],
      "coverage": "Captured scope",
      "formatVersion": 1
    }
  },
  "stage": {
    "fingerprint": "ef9aec4212398e2715fdc38714c1887bb353b4956b67a2f823c45dd55ce86f85",
    "content": {
      "schema": "dispatch",
      "tables": [
        {
          "keys": [
            [
              "Order Lines_Order ID_fkey",
              "Foreign key",
              "FOREIGN KEY (\"Order ID\") REFERENCES dispatch.orders(id)"
            ],
            [
              "Order Lines_pkey",
              "Primary key",
              "PRIMARY KEY (\"Order ID\", \"Line No\")"
            ]
          ],
          "name": "Order Lines",
          "columns": [
            [
              "Order ID",
              "bigint",
              false,
              null
            ],
            [
              "Line No",
              "smallint",
              false,
              null
            ],
            [
              "quantity",
              "integer",
              false,
              "2"
            ],
            [
              "Unit Price",
              "numeric(18,2)",
              false,
              "0.00"
            ],
            [
              "tracking_note",
              "text",
              true,
              null
            ]
          ],
          "indexes": [
            [
              "Line price lookup",
              "CREATE INDEX \"Line price lookup\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Unit Price\")"
            ],
            [
              "Order Lines_pkey",
              "CREATE UNIQUE INDEX \"Order Lines_pkey\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Line No\")"
            ]
          ]
        },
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
        },
        {
          "keys": [
            [
              "orders_pkey",
              "Primary key",
              "PRIMARY KEY (id)"
            ]
          ],
          "name": "orders",
          "columns": [
            [
              "id",
              "bigint",
              false,
              null
            ]
          ],
          "indexes": [
            [
              "orders_pkey",
              "CREATE UNIQUE INDEX orders_pkey ON dispatch.orders USING btree (id)"
            ]
          ]
        },
        {
          "keys": [
            [
              "shipments_order_id_line_no_fkey",
              "Foreign key",
              "FOREIGN KEY (order_id, line_no) REFERENCES dispatch.\"Order Lines\"(\"Order ID\", \"Line No\") ON DELETE CASCADE"
            ],
            [
              "shipments_pkey",
              "Primary key",
              "PRIMARY KEY (id)"
            ]
          ],
          "name": "shipments",
          "columns": [
            [
              "id",
              "bigint",
              false,
              null
            ],
            [
              "order_id",
              "bigint",
              true,
              null
            ],
            [
              "line_no",
              "smallint",
              true,
              null
            ]
          ],
          "indexes": [
            [
              "shipments_pkey",
              "CREATE UNIQUE INDEX shipments_pkey ON dispatch.shipments USING btree (id)"
            ]
          ]
        }
      ],
      "coverage": "Captured scope",
      "formatVersion": 1
    }
  },
  "limited": {
    "fingerprint": "f25d842cd80b65839784c9dbd01c619d591fc6eb6379a3272c4d1aa30e2c296e",
    "content": {
      "schema": "dispatch",
      "tables": [
        {
          "keys": [
            [
              "shipments_order_id_line_no_fkey",
              "Foreign key",
              null
            ],
            [
              "shipments_pkey",
              "Primary key",
              "PRIMARY KEY (id)"
            ]
          ],
          "name": "shipments",
          "columns": [
            [
              "id",
              "bigint",
              false,
              null
            ],
            [
              "order_id",
              "bigint",
              true,
              null
            ],
            [
              "line_no",
              "smallint",
              true,
              null
            ]
          ],
          "indexes": [
            [
              "shipments_pkey",
              "CREATE UNIQUE INDEX shipments_pkey ON dispatch.shipments USING btree (id)"
            ]
          ]
        }
      ],
      "coverage": "Limited",
      "formatVersion": 1
    }
  }
};
