const fixture = {
  "fingerprints": {
    "baseline": "180e9df234e7e4a24bb0a5a0fd54f655fd212fcb4a9680d422bd76b902f41571",
    "limited": "f25d842cd80b65839784c9dbd01c619d591fc6eb6379a3272c4d1aa30e2c296e",
    "changed": "c5d226660a6d4b3d18dbf96170f982a72d7e831ef0a8717d5705c8c41838cdc4"
  },
  "baseline": {
    "schema": "dispatch", "coverage": "Captured scope", "formatVersion": 1,
    "tables": [
      {
        "name": "Order Lines",
        "columns": [
          ["Order ID", "bigint", false, null],
          ["Line No", "smallint", false, null],
          ["quantity", "integer", false, "1"],
          ["Unit Price", "numeric(18,2)", false, "0.00"]
        ],
        "keys": [
          ["Order Lines_Order ID_fkey", "Foreign key", "FOREIGN KEY (\"Order ID\") REFERENCES dispatch.orders(id)"],
          ["Order Lines_pkey", "Primary key", "PRIMARY KEY (\"Order ID\", \"Line No\")"]
        ],
        "indexes": [
          ["Line price lookup", "CREATE INDEX \"Line price lookup\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Unit Price\" DESC)"],
          ["Order Lines_pkey", "CREATE UNIQUE INDEX \"Order Lines_pkey\" ON dispatch.\"Order Lines\" USING btree (\"Order ID\", \"Line No\")"]
        ]
      },
      {
        "name": "orders", "columns": [["id", "bigint", false, null]],
        "keys": [["orders_pkey", "Primary key", "PRIMARY KEY (id)"]],
        "indexes": [["orders_pkey", "CREATE UNIQUE INDEX orders_pkey ON dispatch.orders USING btree (id)"]]
      },
      {
        "name": "shipments",
        "columns": [["id", "bigint", false, null], ["order_id", "bigint", true, null], ["line_no", "smallint", true, null]],
        "keys": [
          ["shipments_order_id_line_no_fkey", "Foreign key", "FOREIGN KEY (order_id, line_no) REFERENCES dispatch.\"Order Lines\"(\"Order ID\", \"Line No\")"],
          ["shipments_pkey", "Primary key", "PRIMARY KEY (id)"]
        ],
        "indexes": [["shipments_pkey", "CREATE UNIQUE INDEX shipments_pkey ON dispatch.shipments USING btree (id)"]]
      }
    ]
  }
};
