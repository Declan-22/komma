#!/usr/bin/env node
/**
 * Generates `latest.json` and `checksums.txt` from built release artifacts.
 *
 * Usage:
 *   node scripts/generate-latest-json.mjs \
 *     --version 0.2.0 \
 *     --base-url https://releases.komma.so \
 *     --dist-dir dist \
 *     --notes "Release notes..."
 */

import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";

function parseArgs(argv) {
  const args = {};
  for (let i = 2; i < argv.length; i++) {
    const key = argv[i];
    if (!key.startsWith("--")) continue;
    const name = key.slice(2);
    const val = argv[i + 1] && !argv[i + 1].startsWith("--") ? argv[++i] : "true";
    args[name] = val;
  }
  return args;
}

function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  const data = fs.readFileSync(filePath);
  hash.update(data);
  return { sha256: hash.digest("hex"), size: data.length };
}

const args = parseArgs(process.argv);
const version = (args.version || "").replace(/^v/, "").trim();
if (!version) {
  console.error("Error: --version is required (e.g. --version 0.2.0)");
  process.exit(1);
}

const baseUrl = (args["base-url"] || "https://releases.komma.so").replace(/\/+$/, "");
const distDir = path.resolve(args["dist-dir"] || "dist");
const notes = args.notes || "";
const pubDate = args["pub-date"] || new Date().toISOString();
const allowPartial = args["allow-partial"] === "true";

const platformSpecs = [
  {
    key: "windows-x86_64",
    file: "Komma-Setup-windows-x64.exe",
  },
  {
    key: "windows-aarch64",
    file: "Komma-Setup-windows-arm64.exe",
  },
  {
    key: "macos-aarch64",
    file: "Komma-macos-arm64.tar.gz",
    dmgFile: "Komma-macos-arm64.dmg",
  },
  {
    key: "macos-x86_64",
    file: "Komma-macos-x64.tar.gz",
    dmgFile: "Komma-macos-x64.dmg",
  },
  {
    key: "linux-x86_64",
    file: "Komma-linux-x64.tar.gz",
  },
  {
    key: "linux-aarch64",
    file: "Komma-linux-arm64.tar.gz",
  },
];

const platforms = {};
const checksumLines = [];
const missing = [];

for (const spec of platformSpecs) {
  const filePath = path.join(distDir, spec.file);
  if (!fs.existsSync(filePath)) {
    missing.push(spec.file);
    continue;
  }
  const { sha256, size } = sha256File(filePath);
  const entry = {
    url: `${baseUrl}/v${version}/${spec.file}`,
    sha256,
    size,
  };
  checksumLines.push(`${sha256}  ${spec.file}`);

  if (spec.dmgFile) {
    const dmgPath = path.join(distDir, spec.dmgFile);
    if (fs.existsSync(dmgPath)) {
      const dmgInfo = sha256File(dmgPath);
      entry.dmg_url = `${baseUrl}/v${version}/${spec.dmgFile}`;
      entry.dmg_sha256 = dmgInfo.sha256;
      entry.dmg_size = dmgInfo.size;
      checksumLines.push(`${dmgInfo.sha256}  ${spec.dmgFile}`);
    } else {
      missing.push(spec.dmgFile);
    }
  }

  platforms[spec.key] = entry;
}

if (missing.length > 0 && !allowPartial) {
  console.error(`Error: Missing expected release artifacts in ${distDir}: ${missing.join(", ")}`);
  process.exit(1);
}

const manifest = {
  version,
  pub_date: pubDate,
  notes,
  platforms,
};

const latestPath = path.join(distDir, "latest.json");
fs.writeFileSync(latestPath, JSON.stringify(manifest, null, 2) + "\n", "utf8");

const checksumsPath = path.join(distDir, "checksums.txt");
fs.writeFileSync(checksumsPath, checksumLines.join("\n") + "\n", "utf8");

console.log(`Generated ${latestPath} for v${version} (${Object.keys(platforms).length} platforms)`);
console.log(`Generated ${checksumsPath}`);
