#!/usr/bin/env node
/**
 * Zero-dependency S3 Multipart Uploader for Cloudflare R2 (supports multi-GB GGUF models).
 *
 * Required env vars (same ones you already added to GitHub Secrets):
 *   R2_ACCOUNT_ID
 *   R2_ACCESS_KEY_ID
 *   R2_SECRET_ACCESS_KEY
 *   R2_BUCKET (defaults to "komma-releases")
 *
 * Usage:
 *   node scripts/upload-r2.mjs <local-file> <remote-key>
 *
 * Example:
 *   node scripts/upload-r2.mjs "$env:APPDATA\komma\models\komma-brief-0.6b-q8\Qwen3-1.7B.Q8_0.gguf" "models/komma-brief-1.7b-q8.gguf"
 */

import fs from "node:fs";
import crypto from "node:crypto";

const [localFile, rawKey] = process.argv.slice(2);
if (!localFile || !rawKey) {
  console.error("Usage: node scripts/upload-r2.mjs <local-file> <remote-key>");
  process.exit(1);
}

const accountId = process.env.R2_ACCOUNT_ID?.trim();
const accessKeyId = process.env.R2_ACCESS_KEY_ID?.trim();
const secretAccessKey = process.env.R2_SECRET_ACCESS_KEY?.trim();
const bucket = (process.env.R2_BUCKET || "komma-releases").trim();

if (!accountId || !accessKeyId || !secretAccessKey) {
  console.error("Missing env vars: R2_ACCOUNT_ID, R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY");
  process.exit(1);
}

const key = rawKey.replace(/^\/+/, "");
const host = `${accountId}.r2.cloudflarestorage.com`;
const region = "auto";
const service = "s3";
const PART_SIZE = 32 * 1024 * 1024; // 32 MB parts

function hmac(k, data) {
  return crypto.createHmac("sha256", k).update(data).digest();
}

function sha256Hex(data) {
  return crypto.createHash("sha256").update(data).digest("hex");
}

function encodeRfc3986(str) {
  return encodeURIComponent(str).replace(/[!'()*]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`);
}

function canonicalQuery(params) {
  return Object.entries(params)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([k, v]) => `${encodeRfc3986(k)}=${encodeRfc3986(v)}`)
    .join("&");
}

async function signedRequest(method, queryObj = {}, body = Buffer.alloc(0), extraHeaders = {}) {
  const now = new Date();
  const amzDate = now.toISOString().replace(/[:-]|\.\d{3}/g, "");
  const dateStamp = amzDate.slice(0, 8);

  const canonicalUri = `/${bucket}/${key.split("/").map(encodeRfc3986).join("/")}`;
  const queryStr = canonicalQuery(queryObj);
  const payloadHash = sha256Hex(body);

  const headers = {
    host,
    "x-amz-content-sha256": payloadHash,
    "x-amz-date": amzDate,
    ...extraHeaders,
  };

  const sortedHeaderKeys = Object.keys(headers)
    .map((k) => k.toLowerCase())
    .sort();
  const canonicalHeaders = sortedHeaderKeys.map((k) => `${k}:${String(headers[k]).trim()}\n`).join("");
  const signedHeaders = sortedHeaderKeys.join(";");

  const canonicalRequest = [
    method,
    canonicalUri,
    queryStr,
    canonicalHeaders,
    signedHeaders,
    payloadHash,
  ].join("\n");

  const credentialScope = `${dateStamp}/${region}/${service}/aws4_request`;
  const stringToSign = [
    "AWS4-HMAC-SHA256",
    amzDate,
    credentialScope,
    sha256Hex(canonicalRequest),
  ].join("\n");

  const kDate = hmac(`AWS4${secretAccessKey}`, dateStamp);
  const kRegion = hmac(kDate, region);
  const kService = hmac(kRegion, service);
  const kSigning = hmac(kService, "aws4_request");
  const signature = crypto.createHmac("sha256", kSigning).update(stringToSign).digest("hex");

  const authorization = `AWS4-HMAC-SHA256 Credential=${accessKeyId}/${credentialScope}, SignedHeaders=${signedHeaders}, Signature=${signature}`;

  const url = `https://${host}${canonicalUri}${queryStr ? `?${queryStr}` : ""}`;
  const res = await fetch(url, {
    method,
    headers: {
      ...headers,
      Authorization: authorization,
    },
    body: method === "GET" || method === "HEAD" ? undefined : body,
  });

  const text = await res.text();
  if (!res.ok) {
    throw new Error(`R2 ${method} ${url} failed (${res.status}): ${text}`);
  }
  return { res, text };
}

async function main() {
  const stat = fs.statSync(localFile);
  const totalBytes = stat.size;
  const totalParts = Math.ceil(totalBytes / PART_SIZE);

  console.log(`Uploading ${localFile} (${(totalBytes / 1024 / 1024).toFixed(1)} MB) -> r2://${bucket}/${key} (${totalParts} parts)...`);

  // 1. Initiate multipart upload
  const init = await signedRequest(
    "POST",
    { uploads: "" },
    Buffer.alloc(0),
    {
      "content-type": "application/octet-stream",
      "cache-control": "public, max-age=31536000, immutable",
    }
  );
  const uploadIdMatch = init.text.match(/<UploadId>([^<]+)<\/UploadId>/);
  if (!uploadIdMatch) {
    throw new Error(`Failed to parse UploadId from R2 response: ${init.text}`);
  }
  const uploadId = uploadIdMatch[1];

  const fd = fs.openSync(localFile, "r");
  const etags = [];
  let uploaded = 0;

  try {
    for (let partNumber = 1; partNumber <= totalParts; partNumber++) {
      const offset = (partNumber - 1) * PART_SIZE;
      const len = Math.min(PART_SIZE, totalBytes - offset);
      const buf = Buffer.allocUnsafe(len);
      fs.readSync(fd, buf, 0, len, offset);

      const { res } = await signedRequest("PUT", { partNumber: String(partNumber), uploadId }, buf);
      const etag = res.headers.get("etag");
      if (!etag) {
        throw new Error(`Missing ETag for part ${partNumber}`);
      }
      etags.push({ partNumber, etag });
      uploaded += len;
      const pct = ((uploaded / totalBytes) * 100).toFixed(1);
      process.stdout.write(`\rUploaded part ${partNumber}/${totalParts} (${pct}%)`);
    }
    console.log("\nCompleting multipart upload...");

    const xmlParts = etags
      .map((p) => `<Part><PartNumber>${p.partNumber}</PartNumber><ETag>${p.etag}</ETag></Part>`)
      .join("");
    const completeBody = Buffer.from(
      `<CompleteMultipartUpload>${xmlParts}</CompleteMultipartUpload>`,
      "utf8"
    );

    await signedRequest("POST", { uploadId }, completeBody, {
      "content-type": "application/xml",
    });

    console.log(`Done! Public URL: https://releases.komma.so/${key}`);
  } catch (err) {
    console.error("\nUpload failed, aborting multipart upload...");
    try {
      await signedRequest("DELETE", { uploadId });
    } catch {}
    throw err;
  } finally {
    fs.closeSync(fd);
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
