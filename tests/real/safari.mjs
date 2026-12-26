// opens a video on the site in the real safari and shortens its pauses: node tests/real/safari.mjs url
import { mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { execFileSync, spawn } from "node:child_process";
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
const screen = (name) => execFileSync("screencapture", ["-x", `pictures/safari-${name}-screen.png`]);
// a canvas only has something in it right after it was drawn
const look = async (name) => {
  screen(name);
  const script = `
    const done = arguments[0], canvas = document.querySelector("canvas");
    let [tries, best] = [0, ""];
    const next = () => {
      const now = canvas.toDataURL();
      if (now.length > best.length) best = now;
      if (++tries > 20) return done(best);
      dispatchEvent(new Event("resize"));
      requestAnimationFrame(next);
    };
    requestAnimationFrame(next);
  `;
  const picture = await ask("POST", "/execute/async", { script, args: [] });
  writeFileSync(`pictures/safari-${name}.png`, Buffer.from(picture.split(",")[1], "base64"));
};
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
  await ask("POST", "/window/rect", { x: 0, y: 30, width: 1180, height: 807 });
  // can this machine show webgl in safari at all?
  await ask("POST", "/url", { url: "about:blank" });
  const card = await run(`
    const canvas = document.body.appendChild(document.createElement("canvas")), gl = canvas.getContext("webgl2");
    const paint = () => (gl.clearColor(1, 0, 0, 1), gl.clear(gl.COLOR_BUFFER_BIT), requestAnimationFrame(paint));
    paint();
    const flat = document.body.appendChild(document.createElement("canvas")).getContext("2d");
    flat.fillStyle = "green";
    flat.fillRect(0, 0, 300, 150);
    return gl.getParameter(gl.RENDERER) + ", " + gl.getParameter(gl.VERSION);
  `);
  console.log("graphics:", card);
  await wait(1000);
  screen("0-red-and-green");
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
  screen("failed");
}
if (session) await ask("DELETE", "").catch(() => {});
driver.kill();
process.exit(failed ? 1 : 0);
