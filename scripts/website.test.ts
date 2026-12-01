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
  assert.match(workflow, /actions\/upload-pages-artifact@v5/);
  assert.match(workflow, /actions\/deploy-pages@v5/);
  assert.match(workflow, /workflow_call:/);
  assert.match(workflow, /website\/release\.json/);
  assert.match(workflow, /release:\n    types:\n      - published/);

  const releaseWorkflow = fs.readFileSync(".github/workflows/release.yml", "utf8");
  assert.match(releaseWorkflow, /uses: \.\/\.github\/workflows\/pages\.yml/);
  assert.match(releaseWorkflow, /pages:\n    name: refresh public landing page\n    needs: publish\n    permissions:\n      contents: read\n      pages: write\n      id-token: write/);
});

