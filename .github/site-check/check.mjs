// Opens each landing page in Chrome and fails on what a reader would hit:
// a critical or serious axe finding (WCAG 2.2 A and AA rules), a page that
// scrolls sideways at 320px or at 200% zoom, a keyboard that cannot reach
// every control or cannot see where it is, and stars that keep moving for
// a reader who asked the system for less motion.
//
// It serves site/ from 127.0.0.1 itself and refuses every other request, so
// nothing leaves the machine (the analytics loader also only runs on the
// published host).
//
//   pnpm install --frozen-lockfile && pnpm check
//
// Chrome comes from the machine: Playwright's "chrome" channel, or the path
// in CHROME_PATH.

import { createServer } from "node:http";
import { readFile, stat } from "node:fs/promises";
import { createRequire } from "node:module";
import { extname, join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";

const SITE = resolve(fileURLToPath(new URL("../../site", import.meta.url)));
const AXE = createRequire(import.meta.url).resolve("axe-core/axe.min.js");
const PAGES = ["/", "/ja/"];
const DESKTOP = { width: 1280, height: 800 };
const NARROWEST = { width: 320, height: 640 };
// 200% zoom of the desktop viewport is the same layout as half its width.
const ZOOMED = { width: DESKTOP.width / 2, height: DESKTOP.height / 2 };
const BLOCKING = new Set(["critical", "serious"]);
const AXE_TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"];
const VAGUE_LINK_TEXT = new Set(["here", "click here", "this", "more", "ここ", "こちら"]);
const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".txt": "text/plain; charset=utf-8",
  ".xml": "application/xml",
};

function serve() {
  const server = createServer(async (req, res) => {
    try {
      const path = decodeURIComponent(new URL(req.url, "http://x").pathname);
      let file = normalize(join(SITE, path));
      if (!file.startsWith(SITE)) throw new Error("outside site/");
      if ((await stat(file)).isDirectory()) file = join(file, "index.html");
      const body = await readFile(file);
      res.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" });
      res.end(body);
    } catch {
      res.writeHead(404);
      res.end();
    }
  });
  return new Promise((done) => server.listen(0, "127.0.0.1", () => done(server)));
}

async function open(browser, url, options = {}) {
  const context = await browser.newContext(options);
  await context.route("**/*", (route) =>
    new URL(route.request().url()).hostname === "127.0.0.1" ? route.continue() : route.abort(),
  );
  const page = await context.newPage();
  await page.goto(url, { waitUntil: "load" });
  return { context, page };
}

async function checkAxe(browser, url, problems) {
  const { context, page } = await open(browser, url, { viewport: DESKTOP });
  await page.addScriptTag({ path: AXE });
  const result = await page.evaluate(
    (tags) => window.axe.run(document, { runOnly: { type: "tag", values: tags } }),
    AXE_TAGS,
  );
  const counts = {};
  for (const v of result.violations) {
    counts[v.impact] = (counts[v.impact] ?? 0) + 1;
    if (BLOCKING.has(v.impact)) {
      const where = v.nodes.map((n) => n.target.join(" ")).join(", ");
      problems.push(`${url}: axe ${v.impact} ${v.id} at ${where}`);
    }
  }
  console.log(`${url}: axe violations by impact ${JSON.stringify(counts)}`);
  await context.close();
}

async function checkReducedMotion(browser, url, problems) {
  const moving = await open(browser, url, { viewport: DESKTOP });
  const running = await moving.page.evaluate(() => document.getAnimations().length);
  await moving.context.close();
  const still = await open(browser, url, { viewport: DESKTOP, reducedMotion: "reduce" });
  const left = await still.page.evaluate(() => document.getAnimations().length);
  await still.context.close();
  console.log(`${url}: animations ${running} normally, ${left} with reduced motion`);
  if (left !== 0) problems.push(`${url}: ${left} animations still run under reduced motion`);
}

async function checkNoSidewaysScroll(browser, url, viewport, problems) {
  const { context, page } = await open(browser, url, { viewport });
  const widths = await page.evaluate(() => ({
    page: document.documentElement.scrollWidth,
    view: document.documentElement.clientWidth,
  }));
  if (widths.page > widths.view) {
    problems.push(`${url}: at ${viewport.width}px the page is ${widths.page}px wide`);
  }
  await context.close();
}

async function checkKeyboard(browser, url, problems) {
  const { context, page } = await open(browser, url, { viewport: DESKTOP });
  const tabbable = await page.evaluate(
    () =>
      [...document.querySelectorAll('a[href], button, input, select, textarea, [tabindex="0"]')]
        .filter((el) => !el.disabled && el.getClientRects().length > 0).length,
  );
  const seen = [];
  for (let i = 0; i < tabbable; i += 1) {
    await page.keyboard.press("Tab");
    seen.push(
      await page.evaluate(() => {
        const el = document.activeElement;
        const style = getComputedStyle(el);
        const box = el.getBoundingClientRect();
        return {
          key: [...document.querySelectorAll("*")].indexOf(el),
          what: el.outerHTML.slice(0, 80),
          isSkip: el.classList.contains("skip"),
          ring: style.outlineStyle !== "none" && parseFloat(style.outlineWidth) > 0,
          inView: box.bottom > 0 && box.top < window.innerHeight,
        };
      }),
    );
  }
  if (!seen[0]?.isSkip) problems.push(`${url}: the first Tab does not reach the skip link`);
  for (const el of seen) {
    if (!el.ring) problems.push(`${url}: no visible focus ring on ${el.what}`);
    if (!el.inView) problems.push(`${url}: focused element is off screen: ${el.what}`);
  }
  const distinct = new Set(seen.map((el) => el.key)).size;
  if (distinct < tabbable) {
    problems.push(`${url}: Tab reached ${distinct} of ${tabbable} controls (a trap or a skip)`);
  }
  const vague = await page.evaluate(
    (words) =>
      [...document.querySelectorAll("a, button")]
        .map((el) => el.textContent.trim().toLowerCase())
        .filter((text) => words.includes(text)),
    [...VAGUE_LINK_TEXT],
  );
  for (const text of vague) problems.push(`${url}: a link says only "${text}"`);
  await context.close();
}

async function main() {
  const server = await serve();
  const base = `http://127.0.0.1:${server.address().port}`;
  const launch = process.env.CHROME_PATH
    ? { executablePath: process.env.CHROME_PATH }
    : { channel: "chrome" };
  const browser = await chromium.launch(launch);
  const problems = [];
  try {
    for (const path of PAGES) {
      const url = base + path;
      await checkAxe(browser, url, problems);
      await checkReducedMotion(browser, url, problems);
      await checkNoSidewaysScroll(browser, url, NARROWEST, problems);
      await checkNoSidewaysScroll(browser, url, ZOOMED, problems);
      await checkKeyboard(browser, url, problems);
    }
  } finally {
    await browser.close();
    server.close();
  }
  for (const problem of problems) console.log(problem);
  console.log(`site-check: ${problems.length} problem(s)`);
  process.exitCode = problems.length ? 1 : 0;
}

main().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
