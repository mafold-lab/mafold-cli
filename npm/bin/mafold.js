#!/usr/bin/env node
// `npx mafold`: runs ~/.mafold/mafold, and puts it there first when it is
// missing. The same file, in the same place, as install.sh and install.ps1, so
// it keeps itself up to date from then on and this package needs no release of
// its own when the cli gets one.
"use strict";

const { spawn, spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const RELEASES = "https://github.com/mafold-lab/mafold-cli/releases";
const TARGETS = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-x64": "x86_64-unknown-linux-gnu",
  "win32-x64": "x86_64-pc-windows-msvc",
  // No arm64 build for Windows yet: it runs the x64 one emulated.
  "win32-arm64": "x86_64-pc-windows-msvc",
};

const win = process.platform === "win32";
const dir = path.join(os.homedir(), ".mafold");
const bin = path.join(dir, win ? "mafold.exe" : "mafold");

async function get(url, init) {
  const res = await fetch(url, init);
  if (!res.ok) throw new Error(`${url} answered ${res.status}`);
  return res;
}

// The stable release is the one Mafold's server names. GitHub's own "latest"
// can be one behind it, and is what we take when the server can't be reached.
async function stable(target) {
  try {
    const res = await get("https://api.mafold.com/api/cliUpdateCheck", {
      method: "POST",
      headers: { "content-type": "application/json", "user-agent": "mafold-npm" },
      body: JSON.stringify({ target, channel: "stable" }),
      signal: AbortSignal.timeout(10_000),
    });
    const { url } = (await res.json()).result;
    if (url.startsWith(`${RELEASES}/download/`)) return url;
  } catch {}
  return `${RELEASES}/latest/download/mafold-${target}`;
}

async function install() {
  const target = TARGETS[`${process.platform}-${process.arch}`];
  if (!target) throw new Error(`there is no build for ${process.platform} ${process.arch} yet`);
  const url = await stable(target);
  console.error(`Downloading mafold (${target})…`);
  const bytes = Buffer.from(await (await get(url)).arrayBuffer());
  const want = (await (await get(`${url}.sha256`)).text()).trim().split(/\s+/)[0].toLowerCase();
  const got = createHash("sha256").update(bytes).digest("hex");
  if (want !== got) throw new Error(`checksum mismatch (expected ${want}, got ${got})`);

  fs.mkdirSync(dir, { recursive: true });
  const tmp = path.join(dir, `mafold.npm-${process.pid}${win ? ".exe" : ""}`);
  try {
    fs.writeFileSync(tmp, bytes, { mode: 0o755 });
    const says = spawnSync(tmp, ["--version"], { encoding: "utf8" });
    if (says.status !== 0) {
      throw new Error(`the build does not run here (Linux needs glibc 2.34 or newer): ${(says.stderr || says.error?.message || `exit ${says.status ?? says.signal}`).trim()}`);
    }
    fs.renameSync(tmp, bin);
    console.error(`${says.stdout.trim()} is in ${bin}`);
  } finally {
    fs.rmSync(tmp, { force: true });
  }
}

async function main() {
  if (!fs.existsSync(bin)) await install();
  const child = spawn(bin, process.argv.slice(2), { stdio: "inherit" });
  // Ctrl-C reaches the child by itself (same terminal); a signal sent to this
  // process alone is passed on.
  process.on("SIGINT", () => {});
  for (const s of ["SIGTERM", "SIGHUP"]) process.on(s, () => child.kill(s));
  child.on("error", fail);
  child.on("exit", (code, signal) => process.exit(code ?? 128 + (os.constants.signals[signal] ?? 0)));
}

function fail(e) {
  const why = e.cause?.message ? `${e.message}: ${e.cause.message}` : e.message;
  console.error(`mafold: ${why}\nOther ways to install: https://mafold.com/docs/cli`);
  process.exit(1);
}

main().catch(fail);
