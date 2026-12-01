import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import vm from "node:vm";

const html = fs.readFileSync("website/index.html", "utf8");
const workflow = fs.readFileSync(".github/workflows/pages.yml", "utf8");

test("landing page references only committed static assets", () => {
  for (const asset of [
    "website/assets/icon.svg",
    "website/assets/dashboard-dark.webp",
    "website/assets/studio-dark.webp",
    "website/assets/models-dark.webp",
  ]) {
    assert.ok(fs.existsSync(asset), `${asset} should exist`);
    assert.ok(html.includes(asset.replace("website/", "")), `${asset} should be referenced`);
  }
});

test("landing page inline JavaScript parses", () => {
  const scripts = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].map((match) => match[1]);
  assert.equal(scripts.length, 1);
  new vm.Script(scripts[0]);
});

test("download buttons have a release metadata path and public fallback", () => {
  assert.match(html, /release\.json/);
  assert.match(html, /api\.github\.com\/repos\/itseasy21\/UseMemo\/releases\/latest/);
  assert.match(html, /browser_download_url/);
});

test("Pages workflow deploys static site and refreshes release metadata", () => {
  assert.match(workflow, /actions\/configure-pages@v6/);
  assert.match(workflow, /secrets\.PAGES_ADMIN_TOKEN/);
  assert.match(workflow, /Detect Pages setup state/);
  assert.match(workflow, /use_admin=true/);
  assert.match(workflow, /enablement: true/);
  assert.match(workflow, /Configure existing GitHub Pages/);
  assert.match(workflow, /actions\/upload-pages-artifact@v5/);
  assert.match(workflow, /actions\/deploy-pages@v5/);
  assert.ok(workflow.includes("workflow_call:\n    secrets:\n      PAGES_ADMIN_TOKEN:"));
  assert.match(workflow, /website\/release\.json/);
  assert.ok(
    workflow.includes(
      "ref: ${{ github.event_name == 'workflow_dispatch' && github.ref_name || github.event.repository.default_branch || 'main' }}",
    ),
  );
  assert.match(workflow, /release:\n    types:\n      - published/);

  const releaseWorkflow = fs.readFileSync(".github/workflows/release.yml", "utf8");
  assert.ok(
    releaseWorkflow.includes(
      "uses: ./.github/workflows/pages.yml\n    secrets:\n      PAGES_ADMIN_TOKEN:",
    ),
  );
  assert.match(releaseWorkflow, /pages:\n    name: refresh public landing page\n    needs: publish\n    permissions:\n      contents: read\n      pages: write\n      id-token: write/);
});

test("preferred download detection avoids mobile devices and ambiguous Macs", () => {
  const start = html.indexOf("      function detectPreferredAsset");
  const end = html.indexOf("\n\n      function loadRelease", start);
  assert.notEqual(start, -1);
  assert.notEqual(end, -1);
  const source = html.slice(start, end).replace(/^      /gm, "");
  const assets = {
    macArm: { name: "mac-arm" },
    macIntel: { name: "mac-intel" },
    windowsMsi: { name: "windows-msi" },
    linuxAppImage: { name: "linux-appimage" },
  };
  const detect = (navigator: object, availableAssets = assets) =>
    vm.runInNewContext(`${source}; detectPreferredAsset(assets)`, { navigator, assets: availableAssets });

  assert.equal(
    detect({ userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)", platform: "MacIntel", maxTouchPoints: 0 }),
    null,
  );
  assert.equal(
    detect(
      { userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)", platform: "MacIntel", maxTouchPoints: 0 },
      { ...assets, macIntel: undefined },
    ),
    null,
  );
  assert.equal(
    detect({
      userAgent: "Mozilla/5.0 (X11; Linux x86_64) Chrome/156 Safari/537.36",
      platform: "Linux x86_64",
      maxTouchPoints: 0,
      userAgentData: { mobile: true, platform: "Android" },
    }),
    null,
  );
  assert.equal(
    detect({ userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)", platform: "MacIntel", maxTouchPoints: 5 }),
    null,
  );
  assert.equal(
    detect({ userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)", platform: "Win32", maxTouchPoints: 0 }),
    assets.windowsMsi,
  );
  assert.equal(
    detect({ userAgent: "Mozilla/5.0 (X11; Linux x86_64)", platform: "Linux x86_64", maxTouchPoints: 0 }),
    assets.linuxAppImage,
  );
});
