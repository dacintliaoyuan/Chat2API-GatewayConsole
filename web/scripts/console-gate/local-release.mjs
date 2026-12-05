import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { loadPlaywright } from "./core.mjs";
import { startFixtureServer } from "./fixture-server.mjs";

const build = resolve(process.argv[2] ?? "release/staged-local");
const identity = JSON.parse(readFileSync(resolve(build, "candidate-build.json"), "utf8"));
assert.equal(identity.role, "local");
assert.equal(identity.line, "production");

const endpoint = "/api/console/um/upstream-faults";
const authEndpoint = "/api/console/um/auth-status";
const now = Math.floor(Date.now() / 1000);
const { chromium } = await loadPlaywright();
const channel = process.platform === "win32" ? "msedge" : "chrome";
const browser = await chromium.launch(process.env.CI ? {} : { channel });
try {
  const server = await startFixtureServer({
    build,
    overrides: {
      "/api/summary": { status: 200, body: { role: "local" } },
      [authEndpoint]: { status: 200, body: {
        state: "needs_login",
        checked_epoch: now,
        verification: {
          source: "auth_watch", verdict: "rejected", upstream_status: 401,
          checked_epoch: now - 10,
        },
      } },
      "/api/console/operations?limit=100": { status: 200, body: { operations: [{
        id: "manual-verify", target: "chat2api", action: "account.um_verify",
        state: "succeeded", created_at: now - 25, finished_at: now - 5,
        result: { verify: "valid", checked_epoch: now - 20 },
      }] } },
      [endpoint]: {
        status: 200,
        body: {
          status: "ok",
          source: "upstream-faults.json",
          active: null,
          history: [{
            id: "release-check",
            classification: "timeout",
            source: "background_probe",
            failures: 1,
            started_epoch: now - 60,
            last_epoch: now - 55,
            recovered_epoch: now - 30,
            recovery_source: "business_request",
            recovery_status: 200,
          }],
          last_check: null,
          next_check_epoch: null,
        },
      },
    },
  });
  try {
    const page = await browser.newPage({ serviceWorkers: "block" });
    const submitted = [];
    await page.route("**/*", (route) => {
      const request = route.request();
      if (request.method() === "POST" && new URL(request.url()).pathname.endsWith("/operations")) {
        submitted.push(request.url());
      }
      return request.url().startsWith(server.url) && ["GET", "HEAD"].includes(request.method())
        ? route.continue()
        : route.abort();
    });
    page.setDefaultTimeout(8_000);
    const url = new URL(`/gw/usagesrv${endpoint}`, server.url).href;
    const assertRead = async (action) => {
      const [response] = await Promise.all([
        page.waitForResponse((response) => response.url() === url),
        action(),
      ]);
      assert.equal(response.status(), 200);
    };
    await assertRead(() => page.goto(`${server.url}#requests/upstream`));
    const panel = page.getByRole("tabpanel", { name: "上游故障", exact: true });
    await panel.getByRole("heading", { name: "上游故障历史" }).waitFor();
    await panel.getByText("已恢复 · timeout", { exact: true }).waitFor();
    await assertRead(() => page.getByRole("button", { name: "刷新", exact: true }).click());
    await panel.getByText("已恢复 · timeout", { exact: true }).waitFor();
    console.log("PASS 本机生产前端直达上游故障、渲染历史、刷新接口（隔离夹具）");

    const authUrl = new URL(`/gw/usagesrv${authEndpoint}`, server.url).href;
    const readAuth = async (action) => {
      const [response] = await Promise.all([
        page.waitForResponse((response) => response.url() === authUrl),
        action(),
      ]);
      assert.equal(response.status(), 200);
      await page.getByText("后台巡检 · HTTP 401", { exact: true }).waitFor();
    };
    await readAuth(() => page.goto(`${server.url}#overview`));
    await readAuth(() => page.getByRole("button", { name: "刷新", exact: true }).click());
    assert.deepEqual(submitted, []);
    console.log("PASS 本机总览只读刷新、较新的后台 401 优先于较晚结束的手动操作（隔离夹具）");
  } finally {
    await server.close();
  }
} finally {
  await browser.close();
}
