// opens a video on the site in the real safari and shortens its pauses: node tests/real/safari.mjs url
import { mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { homedir } from "node:os";

mkdirSync("pictures", { recursive: true });
const driver = spawn("safaridriver", ["-p", "4444"], { stdio: "inherit" });
const wait = (ms) => new Promise((done) => setTimeout(done, ms));
await wait(2000);

let session = "";
const ask = async (method, path, body) => {
  const answer = await fetch(`http://localhost:4444/session${session}${path}`, { method, body: body && JSON.stringify(body) });
  const { value } = await answer.json();
  if (value?.error) throw new Error(`${path}: ${value.message}`);
  return value;
};
const run = (script) => ask("POST", "/execute/sync", { script, args: [] });
const look = async (name) => writeFileSync(`pictures/safari-${name}.png`, Buffer.from(await ask("GET", "/screenshot"), "base64"));
const click = (x, y) => {
  const steps = [{ type: "pointerMove", duration: 50, x, y }, { type: "pointerDown", button: 0 }, { type: "pause", duration: 80 }, { type: "pointerUp", button: 0 }];
  return ask("POST", "/actions", { actions: [{ type: "pointer", id: "mouse", parameters: { pointerType: "mouse" }, actions: steps }] });
};
const press = (value) => {
  const steps = [{ type: "keyDown", value }, { type: "pause", duration: 80 }, { type: "keyUp", value }];
  return ask("POST", "/actions", { actions: [{ type: "key", id: "keys", actions: steps }] });
};

let failed = false;
try {
  const { sessionId, capabilities } = await ask("POST", "", { capabilities: { alwaysMatch: { browserName: "safari" } } });
  session = `/${sessionId}`;
  console.log("safari", capabilities.browserVersion);
  await ask("POST", "/window/rect", { width: 1180, height: 807 });
  await ask("POST", "/url", { url: process.argv[2] });
  for (let i = 0; i < 60 && (await run("return !!document.getElementById('loading')")); i++) await wait(500);
  await wait(2500);
  await run(`
    window.wrong = [];
    addEventListener("error", (e) => wrong.push(e.message));
    addEventListener("unhandledrejection", (e) => wrong.push(String(e.reason)));
  `);
  const [w, h] = await run("return [innerWidth, innerHeight]");
  console.log("page", w, "x", h);
  await look("1-start");
  await click(w / 2, Math.round(h / 2 + 223));
  for (let i = 2; i < 5; i++) {
    await wait(1500);
    await look(`${i}-opened`);
  }
  await click(w / 2 - 200, h - 170);
  await wait(1500);
  await look("5-somewhere-else");
  await press(" ");
  await wait(2500);
  await look("6-playing");
  await press(" ");
  await click(w / 2 - 255, h - 44);
  await wait(1500);
  await look("7-pauses");
  await press("\uE007");
  await wait(2000);
  await look("8-cut");
  await press(" ");
  await wait(4000);
  await look("9-playing-over-cuts");
  await press(" ");
  await click(w - 52, 25);
  await wait(1000);
  await press("\uE007");
  await wait(6000);
  await look("10-saved");
  const wrong = await run("return wrong");
  console.log("errors:", wrong, "saved:", readdirSync(`${homedir()}/Downloads`));
  failed = wrong.length > 0;
} catch (e) {
  failed = true;
  console.log(e.message);
  await look("failed").catch(() => {});
}
if (session) await ask("DELETE", "").catch(() => {});
driver.kill();
process.exit(failed ? 1 : 0);
