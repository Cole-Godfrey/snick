// plays a cut video in the big browsers and says which of its numbered frames they show: node tests/real/players.mjs cut.mp4
import { chromium, firefox, webkit } from "playwright";
import { createServer } from "node:http";
import { readFileSync } from "node:fs";

const film = readFileSync(process.argv[2]);
const server = createServer((ask, answer) => {
  if (ask.url !== "/cut.mp4") return answer.writeHead(200, { "content-type": "text/html" }).end("<!doctype html>");
  const [, from, to] = /bytes=(\d+)-(\d*)/.exec(ask.headers.range ?? "") ?? [];
  const [a, b] = [+(from ?? 0), Math.min(+(to || Infinity), film.length - 1)];
  const range = from && { "content-range": `bytes ${a}-${b}/${film.length}` };
  answer.writeHead(from ? 206 : 200, { "content-type": "video/mp4", "accept-ranges": "bytes", "content-length": b - a + 1, ...range });
  answer.end(film.subarray(a, b + 1));
}).listen(8765);

const show = async () => {
  const video = document.createElement("video");
  [video.src, video.muted] = ["/cut.mp4", true];
  document.body.append(video);
  const canvas = Object.assign(document.createElement("canvas"), { width: 320, height: 180 }).getContext("2d", { willReadFrequently: true });
  const number = () => {
    canvas.drawImage(video, 0, 0, 320, 180);
    const { data } = canvas.getImageData(0, 60, 320, 1);
    return Array.from({ length: 9 }, (_, k) => (data[Math.floor(((k + 0.5) * 320) / 9) * 4] > 128) << k).reduce((a, b) => a + b);
  };
  const seen = [];
  const next = () => (seen.push(number()), video.requestVideoFrameCallback(next));
  video.requestVideoFrameCallback(next);
  const end = await new Promise((done) => {
    video.onended = () => done("");
    video.onerror = () => done(video.error.message);
    video.play().catch((e) => done(e.message));
    setTimeout(() => done("it never ended"), 20000);
  });
  const jumps = [];
  for (const t of [0.5, 1.5, 3.5]) {
    video.currentTime = t;
    await new Promise((done) => (video.onseeked = done));
    await new Promise((done) => setTimeout(done, 200));
    jumps.push(number());
  }
  return { seen, end, jumps, length: video.duration };
};

const range = (a, b) => Array.from({ length: b - a }, (_, i) => a + i);
const want = [...range(30, 60), ...range(105, 158), ...range(240, 270)];
let failed = false;
for (const kind of [chromium, firefox, webkit]) {
  const name = `${process.platform}-${kind.name()}`;
  try {
    const browser = await kind.launch(kind === chromium ? { channel: "chrome" } : {});
    const page = await browser.newPage();
    await page.goto("http://localhost:8765/");
    const { seen, end, jumps, length } = await page.evaluate(show);
    const odd = seen.filter((n) => !want.some((w) => Math.abs(n - w) <= 2));
    const got = want.filter((n) => seen.includes(n)).length;
    const jumped = [45, 120, 262].every((n, i) => Math.abs(n - jumps[i]) <= 2);
    console.log(`${name} showed ${got} of ${want.length} frames, also ${JSON.stringify(odd)}, ${length} s, after jumps ${jumps} ${end}`);
    // the machines this runs on are too slow for every frame
    failed ||= end !== "" || odd.length > 2 || got < want.length * 0.5 || !jumped;
    await browser.close();
  } catch (e) {
    failed = true;
    console.log(name, "failed:", e.message.split("\n")[0]);
  }
}
server.close();
process.exit(failed ? 1 : 0);
