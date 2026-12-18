const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const fs = require("node:fs");
(async () => {
  const b = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH });
  try {
    const p = await b.newPage({ viewport: { width: 1220, height: 860 } });
    p.setDefaultTimeout(6000);
    const errors = [];
    p.on("pageerror", (e) => errors.push(String(e)));
    p.on("console", (m) => {
      if (m.type() === "error") console.log(m.text());
    });
    await p.addInitScript(() => {
      window.mics = 0;
      window.tracks = [];
      Object.defineProperty(navigator.mediaDevices, "getDisplayMedia", {
        value: async () => {
          const c = document.createElement("canvas");
          c.width = 640;
          c.height = 360;
          let i = 0;
          const draw = () => {
            const ctx = c.getContext("2d");
            ctx.fillStyle = "teal";
            ctx.fillRect(0, 0, 640, 360);
            ctx.fillStyle = "white";
            ctx.font = "36px sans-serif";
            ctx.fillText("Test " + i++, 100, 100);
          };
          draw();
          setInterval(draw, 70);
          const s = c.captureStream(15);
          const v = s.getVideoTracks()[0];
          v.getSettings = () => ({ displaySurface: window.surface });
          tracks.push(v);
          return s;
        },
      });
      Object.defineProperty(navigator.mediaDevices, "getUserMedia", {
        value: async () => {
          mics++;
          if (window.denied) throw Error();
          let a = new AudioContext();
          let output = a.createMediaStreamDestination();
          let osc = a.createOscillator();
          osc.connect(output);
          osc.start();
          tracks.push(...output.stream.getTracks());
          return output.stream;
        },
      });
    });
    await p.goto("file://" + process.cwd() + "/docs/scenarios.html");
    const click = (id) => p.click("#" + id),
      value = (id) => p.textContent("#" + id);
    await p.waitForSelector("#record:enabled");
    assert(await p.evaluate(() => window.mics === 0));
    await p.selectOption("#os", "Linux");

    await p.evaluate(() => (window.surface = "monitor"));
    await click("record");
    assert.match(await value("notice"), /단일 창/);
    assert.equal(await p.evaluate(() => window.mics), 0);
    await p.evaluate(() => {
      window.surface = "window";
      window.denied = true;
    });
    await click("record");
    assert.match(await value("notice"), /권한/);
    await p.evaluate(() => (window.denied = false));
    await click("record");
    await p.waitForSelector("#stop:visible");
    await p.waitForTimeout(1300);
    await click("stop");
    await p.waitForSelector("#review:visible");
    console.log("saved", await value("size"));
    assert(await p.evaluate(() => tracks.every((t) => t.readyState === "ended")));
    const download = async (id) => {
      const wait = p.waitForEvent("download");
      await click(id);
      return await wait;
    };
    const saved = await download("download");
    const path = await saved.path();
    await p.reload();
    await p.waitForSelector("#record:enabled");
    assert(await p.evaluate(() => window.mics === 0));
    await p.selectOption("#os", "Linux");
    await p.click(".list button");
    await p.waitForSelector("#review:visible");
    await p.locator("#movie").evaluate((m) => m.play());
    await p.waitForTimeout(210);
    await click("markStart");
    await p.waitForFunction(() => document.querySelector("#movie").readyState >= 2);
    assert((await download("still")).suggestedFilename().endsWith(".png"));
    await p.fill("#start", "0.6");
    await p.fill("#end", "0.1");
    await click("save");
    assert.match(await value("notice"), /순서/);
    await p.fill("#start", "0.1");
    await p.fill("#end", "0.5");
    await p.fill("#note", "private");
    await p.selectOption("#verdict", "pass");
    await click("save");
    await p.waitForSelector("#save:enabled");
    assert.equal(await value("time"), "400 / 400 ms");
    assert.equal(await value("score"), "100.0%");
    const agg = await download("export");
    const txt = fs.readFileSync(await agg.path(), "utf8");
    assert(!txt.includes("private"));
    assert.equal(JSON.parse(txt).p95ms, 400);
    await p.selectOption("#os", "macOS");
    assert.equal(await value("score"), "—");
    await p.selectOption("#os", "Linux");
    await p.click(".list button");
    await p.waitForSelector("#review:visible");
    assert.equal(await p.inputValue("#note"), "private");
    await p.selectOption("#verdict", "error");
    await click("save");
    await p.waitForSelector("#save:enabled");
    assert.equal(await value("errors"), "1건 / 1건");
    await click("new");
    await p.selectOption("#scenario", "S1");
    await p.setInputFiles("#import", {
      name: saved.suggestedFilename(),
      mimeType: saved.suggestedFilename().endsWith(".mp4") ? "video/mp4" : "video/webm",
      buffer: fs.readFileSync(path),
    });
    await p.waitForSelector("#review:visible");
    await click("pending");
    assert.equal(await p.locator(".list button").count(), 1);
    await p.setViewportSize({ width: 370, height: 800 });
    assert(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    p.once("dialog", (d) => d.accept());
    await click("remove");
    await p.waitForSelector("#record:enabled");
    assert.equal(await p.locator(".list button").count(), 0);
    assert.deepEqual(errors, []);
    console.log("Review OK");
  } finally {
    await b.close();
  }
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
