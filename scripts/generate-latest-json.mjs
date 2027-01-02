#!/usr/bin/env node
/**
 * Generates `latest.json`, `latest.json.sig`, and `checksums.txt` from built release artifacts.
 *
 * Usage:
 *   KOMMA_UPDATE_SIGNING_KEY="<pkcs8-pem-or-base64-seed>" \
 *   node scripts/generate-latest-json.mjs \
 *     --version 0.2.0 \
 *     --base-url https://releases.komma.so \
 *     --dist-dir dist \
 *     --notes "Release notes..."
 *
 * Signing key options (in priority order):
 *   --signing-key-file <path>   Path to Ed25519 PKCS#8 PEM or raw 32-byte seed (base64/hex)
 *   --signing-key <value>       Inline Ed25519 PKCS#8 PEM, base64-encoded PEM/DER, or 32-byte seed
 *   KOMMA_UPDATE_SIGNING_KEY    Environment variable containing the signing key
 *   --allow-unsigned            Skip signing (for local dry-runs only; never use in releases)
 */

import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";

// ASN.1 PKCS#8 DER prefix for a raw 32-byte Ed25519 private key seed (RFC 8410).
const ED25519_PKCS8_PREFIX = Buffer.from("302e020100300506032b657004220420", "hex");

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

function loadEd25519PrivateKey(rawInput) {
  const trimmed = rawInput.trim();
  if (!trimmed) {
    throw new Error("Signing key is empty.");
  }

  let keyObj;
  if (trimmed.includes("-----BEGIN")) {
    keyObj = crypto.createPrivateKey(trimmed);
  } else if (/^[0-9a-fA-F]{64}$/.test(trimmed)) {
    const seed = Buffer.from(trimmed, "hex");
    const der = Buffer.concat([ED25519_PKCS8_PREFIX, seed]);
    keyObj = crypto.createPrivateKey({ key: der, format: "der", type: "pkcs8" });
  } else {
    const decoded = Buffer.from(trimmed.replace(/\s+/g, ""), "base64");
    const decodedUtf8 = decoded.toString("utf8");
    if (decodedUtf8.includes("-----BEGIN")) {
      keyObj = crypto.createPrivateKey(decodedUtf8);
    } else if (decoded.length === 32) {
      const der = Buffer.concat([ED25519_PKCS8_PREFIX, decoded]);
      keyObj = crypto.createPrivateKey({ key: der, format: "der", type: "pkcs8" });
    } else if (decoded.length === 48 && decoded[0] === 0x30 && decoded[1] === 0x2e) {
      keyObj = crypto.createPrivateKey({ key: decoded, format: "der", type: "pkcs8" });
    } else {
      throw new Error(
        "Unsupported Ed25519 signing key format. Expected PKCS#8 PEM, base64 PKCS#8 PEM/DER, or 32-byte seed (hex/base64)."
      );
    }
  }

  if (keyObj.asymmetricKeyType !== "ed25519") {
    throw new Error(`Expected an Ed25519 private key, got ${keyObj.asymmetricKeyType || "unknown"}`);
  }
  return keyObj;
}

function signManifestBytes(manifestBytes, privateKey) {
  const signature = crypto.sign(null, manifestBytes, privateKey);
  const publicKey = crypto.createPublicKey(privateKey);
  if (!crypto.verify(null, manifestBytes, publicKey, signature)) {
    throw new Error("Self-verification of generated Ed25519 manifest signature failed.");
  }
  const spki = publicKey.export({ format: "der", type: "spki" });
  const rawPubKey = spki.subarray(spki.length - 32);
  return {
    signatureBase64: signature.toString("base64"),
    publicKeyHex: rawPubKey.toString("hex"),
  };
}

const args = parseArgs(process.argv);
const version = (args.version || "").replace(/^v/, "").trim();
if (!version) {
  console.error("Error: --version is required (e.g. --version 0.2.0)");
  process.exit(1);
}
const SEMVER_RE = /^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$/;
if (!SEMVER_RE.test(version)) {
  console.error(`Error: Invalid --version '${version}'. Expected SemVer (e.g. 0.2.0 or 0.2.0-rc.1).`);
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

const manifestJson = JSON.stringify(manifest, null, 2) + "\n";
const manifestBytes = Buffer.from(manifestJson, "utf8");

const allowUnsigned = args["allow-unsigned"] === "true";
let rawSigningKey = "";
if (args["signing-key-file"]) {
  rawSigningKey = fs.readFileSync(path.resolve(args["signing-key-file"]), "utf8");
} else if (args["signing-key"]) {
  rawSigningKey = args["signing-key"];
} else if (process.env.KOMMA_UPDATE_SIGNING_KEY) {
  rawSigningKey = process.env.KOMMA_UPDATE_SIGNING_KEY;
}

if (!rawSigningKey.trim() && !allowUnsigned) {
  console.error(
    "Error: Ed25519 signing key is required (set KOMMA_UPDATE_SIGNING_KEY or pass --signing-key / --signing-key-file). " +
      "Pass --allow-unsigned only for local dry-runs."
  );
  process.exit(1);
}

const latestPath = path.join(distDir, "latest.json");
fs.writeFileSync(latestPath, manifestBytes);

let sigPath = null;
let pubKeyHex = null;
if (rawSigningKey.trim()) {
  const privateKey = loadEd25519PrivateKey(rawSigningKey);
  const { signatureBase64, publicKeyHex } = signManifestBytes(manifestBytes, privateKey);
  sigPath = path.join(distDir, "latest.json.sig");
  fs.writeFileSync(sigPath, signatureBase64 + "\n", "utf8");
  pubKeyHex = publicKeyHex;
}

const checksumsPath = path.join(distDir, "checksums.txt");
fs.writeFileSync(checksumsPath, checksumLines.join("\n") + "\n", "utf8");

console.log(`Generated ${latestPath} for v${version} (${Object.keys(platforms).length} platforms)`);
if (sigPath) {
  console.log(`Generated ${sigPath} (Ed25519 public key: ${pubKeyHex})`);
} else {
  console.warn("Warning: --allow-unsigned set; skipped generating latest.json.sig");
}
console.log(`Generated ${checksumsPath}`);
