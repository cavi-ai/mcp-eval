import { createHash } from "node:crypto";
import { chmod, mkdtemp, mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const MODULE_PATH = fileURLToPath(import.meta.url);
const DEFAULT_PACKAGE_ROOT = path.resolve(path.dirname(MODULE_PATH), "..");

export function releaseUrl(manifest, asset) {
  return `https://github.com/${manifest.repository}/releases/download/${manifest.tag}/${asset.archive}`;
}

function assetFor(manifest, platform, arch) {
  const key = `${platform}-${arch}`;
  const asset = manifest.assets?.[key];
  if (!asset) throw new Error(`mcp-eval: unsupported platform ${key}`);
  return asset;
}

/** Waits before each retry; a failure after the last one is final. */
const RETRY_DELAYS_MS = [1_000, 3_000];

/** A failure another attempt can cure: a dropped connection, a timeout, or a 408, 429, or 5xx answer. */
class TransientDownloadError extends Error {}

function transientStatus(status) {
  return status === 408 || status === 429 || status >= 500;
}

async function downloadOnce(url, { maxBytes, expectedBytes }) {
  let response;
  try {
    response = await fetch(url, {
      redirect: "follow",
      signal: AbortSignal.timeout(30_000),
    });
  } catch (error) {
    throw new TransientDownloadError(`mcp-eval: download failed (${error.message}) for ${url}`);
  }
  if (!response.ok) {
    const message = `mcp-eval: download failed (${response.status}) for ${url}`;
    throw transientStatus(response.status) ? new TransientDownloadError(message) : new Error(message);
  }

  const contentLength = Number(response.headers.get("content-length"));
  if (Number.isFinite(contentLength) && maxBytes !== undefined && contentLength > maxBytes) {
    throw new Error(`mcp-eval: download exceeds the pinned size for ${url}`);
  }
  if (!response.body) throw new Error(`mcp-eval: download returned no body for ${url}`);

  const chunks = [];
  let total = 0;
  let oversized = false;
  try {
    for await (const chunk of response.body) {
      total += chunk.byteLength;
      if (maxBytes !== undefined && total > maxBytes) {
        oversized = true;
        break;
      }
      chunks.push(Buffer.from(chunk));
    }
  } catch (error) {
    throw new TransientDownloadError(`mcp-eval: download interrupted (${error.message}) for ${url}`);
  }
  if (oversized) throw new Error(`mcp-eval: download exceeds the pinned size for ${url}`);
  if (expectedBytes !== undefined && total !== expectedBytes) {
    throw new Error(`mcp-eval: download size mismatch for ${url}: expected ${expectedBytes}, received ${total}`);
  }
  return Buffer.concat(chunks, total);
}

/** Integrity and 4xx failures are final; transient ones are retried after each delay in turn. */
async function download(url, { maxBytes, expectedBytes, retryDelaysMs = RETRY_DELAYS_MS } = {}) {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return await downloadOnce(url, { maxBytes, expectedBytes });
    } catch (error) {
      if (!(error instanceof TransientDownloadError)) throw error;
      if (attempt > retryDelaysMs.length) {
        throw new Error(attempt > 1 ? `${error.message} after ${attempt} attempts` : error.message);
      }
      await new Promise((resolve) => setTimeout(resolve, retryDelaysMs[attempt - 1]));
    }
  }
}

function verifyCompanion(bytes, asset) {
  const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  const match = /^([a-f0-9]{64})  ([^\r\n]+)\r?\n?$/u.exec(text);
  if (!match || match[2] !== asset.archive) {
    throw new Error(`mcp-eval: invalid checksum companion for ${asset.archive}`);
  }
  if (match[1] !== asset.sha256) {
    throw new Error(`mcp-eval: checksum companion does not match the pinned SHA-256 for ${asset.archive}`);
  }
}

function extractBinaries(archivePath, destination, binaryNames) {
  const args = archivePath.endsWith(".zip")
    ? ["-xf", archivePath, "-C", destination, ...binaryNames]
    : ["-xzf", archivePath, "-C", destination, ...binaryNames];
  const extracted = spawnSync("tar", args, { encoding: "utf8" });
  if (extracted.error) throw new Error(`mcp-eval: could not run tar: ${extracted.error.message}`);
  if (extracted.status !== 0) {
    throw new Error(`mcp-eval: archive extraction failed: ${extracted.stderr.trim()}`);
  }
}

export async function installRelease({
  manifest,
  packageRoot = DEFAULT_PACKAGE_ROOT,
  platform = process.platform,
  arch = process.arch,
  downloadBaseUrl,
  retryDelaysMs = RETRY_DELAYS_MS,
}) {
  const asset = assetFor(manifest, platform, arch);
  const assetUrl = downloadBaseUrl == null
    ? releaseUrl(manifest, asset)
    : `${downloadBaseUrl}/${asset.archive}`;
  const checksumUrl = `${assetUrl}.sha256`;
  const npmRoot = path.join(packageRoot, "npm");
  const vendorRoot = path.join(npmRoot, "vendor");
  await mkdir(npmRoot, { recursive: true });
  const staging = await mkdtemp(path.join(npmRoot, ".mcpeval-install-"));
  let installed = false;

  try {
    verifyCompanion(await download(checksumUrl, { maxBytes: 1024, retryDelaysMs }), asset);
    const archive = await download(assetUrl, { maxBytes: asset.size, expectedBytes: asset.size, retryDelaysMs });
    const actual = createHash("sha256").update(archive).digest("hex");
    if (actual !== asset.sha256) {
      throw new Error(`mcp-eval: archive SHA-256 mismatch for ${asset.archive}`);
    }

    const archivePath = path.join(staging, asset.archive);
    await writeFile(archivePath, archive);
    const binaryNames = ["mcpeval", "mcpeval-demo"]
      .map((name) => platform === "win32" ? `${name}.exe` : name);
    extractBinaries(archivePath, staging, binaryNames);
    await rm(archivePath, { force: true });
    if (platform !== "win32") {
      for (const name of binaryNames) await chmod(path.join(staging, name), 0o755);
    }
    await writeFile(path.join(staging, ".version"), `${manifest.tag} ${asset.target}\n`);

    await rm(vendorRoot, { recursive: true, force: true });
    await rename(staging, vendorRoot);
    installed = true;
    return { binary: path.join(vendorRoot, binaryNames[0]), target: asset.target };
  } finally {
    if (!installed) await rm(staging, { recursive: true, force: true });
  }
}

async function main() {
  const manifest = JSON.parse(await readFile(path.join(DEFAULT_PACKAGE_ROOT, "distribution/release.json"), "utf8"));
  const result = await installRelease({ manifest });
  console.log(`mcp-eval: installed ${manifest.version} (${result.target})`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === MODULE_PATH) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
