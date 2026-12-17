const applyFixture = {
  "reference": "240dd5ca9c1ba6245d30d0f8908f2ebb6d886d1e4a7f98236dcb423eb90ee10f",
  "before": "ef9aec4212398e2715fdc38714c1887bb353b4956b67a2f823c45dd55ce86f85",
  "after": "3db446ec7dabd59bfe1a7666301cd63ed218d890160764e0caed7f771d2fa5fd",
  "stale": "549385e7832129f6e46ea57cf31b3eab4be4ed3ebadda5fa1e0d0ffe9dcc6339",
  "mixed": "96243e29a4e7362b1b406525a6ec0c75c86439fef24fd48e34b85970f3d54014",
  "sql": "BEGIN;\n\nALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ADD COLUMN \"packing_slot\" pg_catalog.int2;\n\nCREATE INDEX \"Packing slot lookup\"\n  ON \"dispatch\".\"Order Lines\" USING btree (\"packing_slot\");\n\nALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ALTER COLUMN \"quantity\" SET DEFAULT 1;\n\nCOMMIT;",
  "sqlHash": "5f4312d87df01ea6932dab0f3d871ae4efddc90fccd6e69bd29f840584804268",
  "steps": [
    "ALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ADD COLUMN \"packing_slot\" pg_catalog.int2;",
    "CREATE INDEX \"Packing slot lookup\"\n  ON \"dispatch\".\"Order Lines\" USING btree (\"packing_slot\");",
    "ALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ALTER COLUMN \"quantity\" SET DEFAULT 1;"
  ],
  "remaining": [
    {
      "table": "Order Lines",
      "kind": "columns",
      "name": "tracking_note"
    },
    {
      "table": "Order Lines",
      "kind": "indexes",
      "name": "Line price lookup"
    },
    {
      "table": "delivery_zones",
      "kind": "table",
      "name": "delivery_zones"
    },
    {
      "table": "package_tags",
      "kind": "table",
      "name": "package_tags"
    },
    {
      "table": "shipments",
      "kind": "keys",
      "name": "shipments_order_id_line_no_fkey"
    }
  ]
};
