// uses the site a little in the three big browsers: node tests/real/browsers.mjs url
import { chromium, firefox, webkit } from "playwright";
import { mkdirSync, statSync } from "node:fs";

mkdirSync("pictures", { recursive: true });
let failed = false;
for (const kind of [chromium, firefox, webkit]) {
  const name = `${process.platform}-${kind.name()}`;
  // without a screen firefox has no webgl on linux, so there it gets a pretend one
  const browser = await kind.launch({ headless: name !== "linux-firefox" });
  const page = await browser.newPage({ viewport: { width: 1180, height: 720 }, acceptDownloads: true });
  page.on("pageerror", (e) => ((failed = true), console.log(name, "error:", e.message)));
  page.on("console", (m) => ["error", "warning"].includes(m.type()) && console.log(name, m.type(), m.text().slice(0, 300)));
  // counts the threads that came and went
  await page.addInitScript(() => {
    window.helpers = { came: 0, went: 0 };
    window.Worker = class extends Worker {
      constructor(...a) {
        super(...a);
        helpers.came++;
      }
      terminate() {
        helpers.went++;
        super.terminate();
      }
    };
  });
  const look = (what) => page.screenshot({ path: `pictures/${name}-${what}.png` });
  try {
    await page.goto(process.argv[2]);
    await page.waitForFunction(() => !document.getElementById("loading"), null, { timeout: 60000 });
    await page.waitForTimeout(2500);
    await look("1-start");
    await page.mouse.click(590, 559);
    await page.waitForTimeout(2500);
    // its words would be in the way
    await page.keyboard.press("w");
    await page.waitForTimeout(500);
    await page.keyboard.press("Space");
    await page.waitForTimeout(2500);
    await look("2-playing");
    await page.keyboard.press("Space");
    await page.mouse.move(300, 300);
    await page.mouse.down();
    for (let x = 300; x <= 420; x += 10) {
      await page.mouse.move(x, 310);
      await page.waitForTimeout(20);
    }
    await page.mouse.up();
    await page.keyboard.press("k");
    await page.waitForTimeout(800);
    await look("3-kept");
    await page.mouse.click(1128, 25);
    await page.waitForTimeout(800);
    await look("4-saving");
    const download = page.waitForEvent("download", { timeout: 30000 });
    await page.mouse.click(920, 208);
    const file = await download;
    console.log(name, "saved", file.suggestedFilename());

    await page.goto("about:blank");
    await page.goto(process.argv[2]);
    await page.waitForFunction(() => !document.getElementById("loading"), null, { timeout: 60000 });
    await page.waitForTimeout(2500);
    await page.mouse.click(590, 583);
    await page.waitForTimeout(6000);
    await look("5-video");
    await page.keyboard.press("Space");
    await page.waitForTimeout(3000);
    await look("6-video-playing");
    await page.keyboard.press("Space");
    // shorten pauses
    await page.mouse.click(335, 676);
    await page.waitForTimeout(800);
    await look("7-video-pauses");
    await page.keyboard.press("Enter");
    await page.waitForTimeout(1500);
    await page.mouse.click(1128, 25);
    await page.waitForTimeout(800);
    await look("8-video-saving");
    const video = page.waitForEvent("download", { timeout: 60000 });
    await page.keyboard.press("Enter");
    const saved = await video;
    console.log(name, "saved", saved.suggestedFilename(), statSync(await saved.path()).size, "bytes");

    // the words are there already, so it writes them down again, and then a few get cut out
    await page.mouse.click(1104, 372);
    await page.waitForTimeout(800);
    await look("9-words-asking");
    const since = Date.now();
    await page.mouse.click(689, 354);
    await page.waitForFunction(() => helpers.came > 0 && helpers.came === helpers.went, null, { timeout: 240000 });
    await page.waitForTimeout(1000);
    console.log(name, "wrote it down in", Math.round((Date.now() - since) / 1000), "seconds");
    await look("10-words");
    await page.mouse.move(560, 133);
    await page.mouse.down();
    await page.mouse.move(650, 133, { steps: 5 });
    await page.mouse.move(700, 133, { steps: 5 });
    await page.waitForTimeout(100);
    await page.mouse.up();
    await page.waitForTimeout(300);
    await look("11-words-selected");
    await page.keyboard.press("Delete");
    await page.waitForTimeout(800);
    await look("12-words-cut");
  } catch (e) {
    failed = true;
    console.log(name, "failed:", e.message.split("\n")[0]);
    await look("failed").catch(() => {});
  }
  await browser.close();
}
process.exit(failed ? 1 : 0);
