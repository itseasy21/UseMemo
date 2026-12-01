#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";

// Tauri generates Android projects with Maven Central after google(). Insert a
// Google-hosted Maven Central mirror first because the plugin portal redirect can
// rate-limit fresh development and CI machines. Normal repositories remain as fallback.

const projectDir = process.argv[2];
if (!projectDir) {
  console.error("usage: patch-android-gradle-repos.mjs <android-project-dir>");
  process.exit(2);
}

const mirror = 'maven { url = uri("https://maven-central.storage-download.googleapis.com/maven2/") }';
const files = [
  "build.gradle.kts",
  path.join("buildSrc", "build.gradle.kts"),
];

for (const relative of files) {
  const file = path.join(projectDir, relative);
  if (!fs.existsSync(file)) continue;
  const source = fs.readFileSync(file, "utf8");
  if (source.includes("maven-central.storage-download.googleapis.com/maven2")) continue;
  const patched = source.replaceAll(
    /(^([ \t]*)repositories \{\r?\n)(?!\s*maven \{ url = uri\("https:\/\/maven-central\.storage-download\.googleapis\.com\/maven2\/"\) \})/gm,
    (match, _line, indent) => `${match}${indent}    ${mirror}\n`,
  );
  if (patched === source) {
    console.error(`could not patch Gradle repositories in ${file}`);
    process.exit(1);
  }
  fs.writeFileSync(file, patched);
}
