const assert = require("node:assert/strict");
const { summarize, latency } = require("./docs/scenarios.js");
const trial = (verdict, scenario = "W1", start = null, end = null) => ({
  verdict,
  scenario,
  start,
  end,
});

assert.equal(summarize([]).completion, null);
assert.equal(summarize([trial("pass", "S1")]).completion, null);
assert.equal(summarize([trial("pass"), trial("pending")]).completion, null);
const data = summarize([
  trial("pass", "W1", 0, 0.29),
  trial("pass", "W2", 1.2, 2.3),
  trial("pass"),
  trial("error", "W3", 0, 123),
  trial("unknown"),
  trial("fail"),
  trial("pass", "S1", 0, 111),
  trial("error", "S2"),
  trial("pending", "S1"),
]);
assert.equal(data.completion, 0.5);
assert.equal(data.errors, 2);
assert.equal(data.reviewed, 8);
assert.equal(data.safetyPassed, 1);
assert.equal(data.safetyPending, 1);
assert.equal(data.safetyTotal, 3);
assert.equal(data.attempts.W4, 0);
assert.equal(data.timed, 2);
assert.equal(data.p50ms, 290);
assert.equal(data.p95ms, 1100);
assert.equal(latency(null, 0.5), null);
assert.equal(latency(1, 0.5), null);
assert.equal(latency(0, 0), 0);
assert.equal(latency(-1, 0), null);
