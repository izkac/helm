/**
 * IO layer for the deterministic visual harness: PNG decode/encode through
 * the already-installed ffmpeg (the same decoder used for the reference
 * measurement), SHA-256 hashing, binary-embeds-current-frontend verification,
 * and the canonical environment record. All pixel math lives in the pure
 * `visualDiff.ts`; this module is exercised through the real e2e spec.
 */
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import os from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import type { RgbaImage } from "./visualDiff.ts";

const FRONTEND_DIR = fileURLToPath(new URL("../..", import.meta.url));
export const REPO_ROOT = fileURLToPath(new URL("../../../../..", import.meta.url));
export const EVIDENCE_DIR = join(
  REPO_ROOT,
  "design/workspace-refresh/evidence/workspace-visual-foundation",
);

function run(
  command: string,
  args: string[],
  input?: Buffer,
): Promise<{ stdout: Buffer; stderr: Buffer }> {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ["pipe", "pipe", "pipe"] });
    const stdout: Buffer[] = [];
    const stderr: Buffer[] = [];
    child.stdout.on("data", (chunk: Buffer) => stdout.push(chunk));
    child.stderr.on("data", (chunk: Buffer) => stderr.push(chunk));
    child.on("error", reject);
    child.on("close", (code) => {
      if (code === 0) {
        resolve({ stdout: Buffer.concat(stdout), stderr: Buffer.concat(stderr) });
      } else {
        reject(
          new Error(
            `${command} ${args.join(" ")} exited ${code}: ${Buffer.concat(stderr).toString("utf8").trim()}`,
          ),
        );
      }
    });
    child.stdin.on("error", () => undefined);
    if (input) child.stdin.end(input);
    else child.stdin.end();
  });
}

/** PNG dimensions from the IHDR header without decoding. */
export async function pngSize(path: string): Promise<{ width: number; height: number }> {
  const handle = await readFile(path);
  const pngSignature = handle.subarray(0, 8).toString("hex");
  if (pngSignature !== "89504e470d0a1a0a" || handle.subarray(12, 16).toString("ascii") !== "IHDR") {
    throw new Error(`${path} is not a PNG with an IHDR header`);
  }
  return { width: handle.readUInt32BE(16), height: handle.readUInt32BE(20) };
}

export async function decodePng(path: string): Promise<RgbaImage> {
  const { width, height } = await pngSize(path);
  const { stdout } = await run("ffmpeg", [
    "-v", "error",
    "-i", path,
    "-f", "rawvideo",
    "-pix_fmt", "rgba",
    "-",
  ]);
  if (stdout.length !== width * height * 4) {
    throw new Error(
      `decoded ${path}: expected ${width * height * 4} RGBA bytes, got ${stdout.length}`,
    );
  }
  return { width, height, data: new Uint8Array(stdout) };
}

export async function encodePng(image: RgbaImage, path: string): Promise<void> {
  await mkdir(dirname(path), { recursive: true });
  await run(
    "ffmpeg",
    [
      "-v", "error",
      "-y",
      "-f", "rawvideo",
      "-pix_fmt", "rgba",
      "-s", `${image.width}x${image.height}`,
      "-i", "-",
      "-frames:v", "1",
      path,
    ],
    Buffer.from(image.data),
  );
}

export async function sha256File(path: string): Promise<string> {
  return createHash("sha256").update(await readFile(path)).digest("hex");
}

async function probe(command: string, args: string[]): Promise<string | null> {
  try {
    const { stdout } = await run(command, args);
    return stdout.toString("utf8").trim() || null;
  } catch {
    return null;
  }
}

export interface FrontendAssetRecord {
  file: string;
  sha256: string;
  embeddedInBinary: boolean;
}

/**
 * Prove the instrumented binary embeds the *current* `dist/`: the hashed
 * asset names referenced by `dist/index.html` must appear verbatim in the
 * binary bytes (Tauri bakes `frontendDist` in at compile time). A stale
 * binary built before the last `npm run build` fails this check.
 */
export async function verifyBinaryFrontendAssets(
  binaryPath: string,
): Promise<{ distIndexSha256: string; assets: FrontendAssetRecord[] }> {
  const distDir = join(FRONTEND_DIR, "dist");
  const indexHtml = await readFile(join(distDir, "index.html"), "utf8");
  const assetNames = [...indexHtml.matchAll(/assets\/[\w.-]+\.(?:js|css)/g)].map((m) => m[0]);
  if (assetNames.length === 0) {
    throw new Error(`dist/index.html references no hashed assets; run npm run build first`);
  }
  const binaryBytes = await readFile(binaryPath);
  const assets: FrontendAssetRecord[] = [];
  for (const name of [...new Set(assetNames)]) {
    assets.push({
      file: name,
      sha256: await sha256File(join(distDir, name)),
      embeddedInBinary: binaryBytes.includes(name),
    });
  }
  return {
    distIndexSha256: createHash("sha256").update(indexHtml).digest("hex"),
    assets,
  };
}

export interface EnvironmentRecord {
  capturedAt: string;
  purpose: string;
  commit: string | null;
  workingTreeDirty: boolean | null;
  binaryPath: string;
  binarySha256: string;
  frontend: { distIndexSha256: string; assets: FrontendAssetRecord[] };
  os: { platform: string; release: string; arch: string; desktop: string | null; display: string | null };
  webview: { webkitGtk: string | null; gtk: string | null; dmabufRendererDisabled: string | null };
  fonts: { systemUiMatch: string | null };
  iconTheme: string | null;
  locale: { lcAll: string | null; lang: string | null; timezone: string | null };
}

export async function collectEnvironment(options: {
  binaryPath: string;
  purpose: string;
  childEnv: NodeJS.ProcessEnv;
}): Promise<EnvironmentRecord> {
  const commit = await probe("git", ["-C", REPO_ROOT, "rev-parse", "HEAD"]);
  const status = await probe("git", ["-C", REPO_ROOT, "status", "--porcelain"]);
  const frontend = await verifyBinaryFrontendAssets(options.binaryPath);
  const iconThemeRaw =
    (await probe("gsettings", ["get", "org.cinnamon.desktop.interface", "icon-theme"])) ??
    (await probe("gsettings", ["get", "org.gnome.desktop.interface", "icon-theme"]));
  return {
    capturedAt: new Date().toISOString(),
    purpose: options.purpose,
    commit,
    workingTreeDirty: status === null ? null : status.length > 0,
    binaryPath: options.binaryPath,
    binarySha256: await sha256File(options.binaryPath),
    frontend,
    os: {
      platform: os.platform(),
      release: os.release(),
      arch: os.arch(),
      desktop: process.env.XDG_CURRENT_DESKTOP ?? null,
      display: process.env.DISPLAY ?? null,
    },
    webview: {
      webkitGtk:
        (await probe("dpkg-query", ["-W", "-f=${Version}", "libwebkit2gtk-4.1-0"])) ??
        (await probe("dpkg-query", ["-W", "-f=${Version}", "libwebkit2gtk-4.0-37"])),
      gtk:
        (await probe("pkg-config", ["--modversion", "gtk+-3.0"])) ??
        (await probe("dpkg-query", ["-W", "-f=${Version}", "libgtk-3-0t64"])),
      dmabufRendererDisabled: options.childEnv.WEBKIT_DISABLE_DMABUF_RENDERER ?? null,
    },
    fonts: {
      systemUiMatch: await probe("fc-match", ["-f", "%{family} %{style} (%{file})\n", "system-ui"]),
    },
    iconTheme: iconThemeRaw ? iconThemeRaw.replace(/^'|'$/g, "") : null,
    locale: {
      lcAll: options.childEnv.LC_ALL ?? null,
      lang: options.childEnv.LANG ?? null,
      timezone: options.childEnv.TZ ?? null,
    },
  };
}

export async function writeEvidenceJson(name: string, value: unknown): Promise<string> {
  const path = join(EVIDENCE_DIR, name);
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, `${JSON.stringify(value, null, 2)}\n`, "utf8");
  return path;
}
