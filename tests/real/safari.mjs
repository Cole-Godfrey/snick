// cuts the pauses out of a video on the site in the real safari: node tests/real/safari.mjs url
// github's machines can't show a canvas in safari, so this only looks at what gets saved
import { spawn } from "node:child_process";
import { existsSync, statSync } from "node:fs";
import { homedir } from "node:os";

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
const act = (type, id, more, down, up, first = []) =>
  ask("POST", "/actions", { actions: [{ type, id, ...more, actions: [...first, down, { type: "pause", duration: 80 }, up] }] });
const click = (x, y) => {
  const move = { type: "pointerMove", duration: 50, x: Math.round(x), y: Math.round(y) };
  const mouse = { parameters: { pointerType: "mouse" } };
  return act("pointer", "mouse", mouse, { type: "pointerDown", button: 0 }, { type: "pointerUp", button: 0 }, [move]);
};
const press = (value) => act("key", "keys", {}, { type: "keyDown", value }, { type: "keyUp", value });
const enter = "\uE007";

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
  await click(w / 2, h / 2 + 223);
  await wait(5000);
  await press(" ");
  await wait(2500);
  await press(" ");
  // shorten pauses
  await click(w / 2 - 255, h - 44);
  await wait(1500);
  await press(enter);
  await wait(2000);
  await click(w - 52, 25);
  await wait(1000);
  await press(enter);
  const file = `${homedir()}/Downloads/hammer and feather cut.mp4`;
  for (let i = 0; i < 30 && !existsSync(file); i++) await wait(1000);
  const wrong = await run("return wrong");
  console.log("saved", statSync(file).size, "bytes, errors:", wrong);
  failed = wrong.length > 0;
} catch (e) {
  failed = true;
  console.log(e.message);
}
if (session) await ask("DELETE", "").catch(() => {});
driver.kill();
process.exit(failed ? 1 : 0);
