// action, size, and count come from the checked-in fixture manager.
const admin = db.getSiblingDB("admin");
const equal = require("assert").strictEqual;
equal(admin.auth("ds_fixture", require("fs").readFileSync("/run/secrets/password", "utf8").trim()).ok, 1);
const fixture = db.getSiblingDB("datastratum_fixture");
const control = fixture.fixture_control;
const activity = fixture.activity;
const marker = { _id: "activity", size };
const state = control.findOne({ _id: "activity" });
if (state && state.size !== size) throw new Error("This fixture already has a different dataset size");
if (action === "seed" && (!state || state.status !== "complete")) {
  if (!state && activity.findOne()) throw new Error("The activity collection contains unmanaged data");
  control.updateOne(marker, { $setOnInsert: { status: "seeding" } }, { upsert: true });
  for (let start = 1; start <= count; start += 500) {
    const batch = [];
    for (let i = start; i < start + 500 && i <= count; i++) {
      const id = ObjectId(i.toString(16).padStart(24, "0"));
      const event = {
        _id: id, sequence: i, event: ["view", "checkout", "payment"][i % 3],
        customerId: NumberLong(String(1 + ((i - 1) % customerCount))),
        amount: Decimal128.fromString(i + ".00000001"),
        at: new Date(Date.UTC(2024, 0, 1) + i * 1000),
        binary: Binary.createFromBase64("AP+r"), notes: i % 2 ? null : "",
      };
      batch.push({ replaceOne: { filter: { _id: id }, replacement: event, upsert: true } });
    }
    activity.bulkWrite(batch, { ordered: true });
  }
  activity.createIndex({ customerId: 1, at: -1 });
  control.updateOne(marker, { $set: { status: "complete" } });
}
equal(control.findOne(marker)?.status, "complete");
equal(activity.countDocuments({}), count);
const first = activity.findOne({ _id: ObjectId("000000000000000000000001") });
equal(first.amount.toString(), "1.00000001");
equal(first.at.toISOString(), "2024-01-01T00:00:01.000Z");
equal(first.binary.toString("base64"), "AP+r");
equal(first.notes, null);
equal(activity.findOne({ sequence: 2 }).notes, "");
print("Verified " + count + " MongoDB activity documents.");
