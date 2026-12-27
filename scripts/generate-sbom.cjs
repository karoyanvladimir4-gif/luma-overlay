#!/usr/bin/env node
/*
 * Generates a CycloneDX 1.5 SBOM covering the application, the setup-tools
 * crate, all Rust dependencies and the real build artifacts in dist/ with
 * their SHA-256 hashes and sizes.
 *
 * Usage: node scripts/generate-sbom.cjs [--dist <dir>]
 * The file is written to <dist>/sbom.cdx.json and must be produced in the same
 * CI job that built the artifacts (never committed/published stale).
 */
"use strict";
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");

const args = process.argv.slice(2);
let distDir = path.join(__dirname, "..", "dist");
const distIdx = args.indexOf("--dist");
if (distIdx >= 0 && args[distIdx + 1]) distDir = path.resolve(args[distIdx + 1]);

const root = path.resolve(__dirname, "..");
const manifest = path.join(root, "src-tauri", "Cargo.toml");
const meta = JSON.parse(
  execFileSync("cargo", ["metadata", "--manifest-path", manifest, "--offline", "--format-version", "1"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  })
);
const rootId = meta.resolve && meta.resolve.root;
const workspaceIds = new Set(meta.workspace_members || []);
const packages = meta.packages.filter((p) => p.id !== rootId && p.source !== null);
const lockText = fs.readFileSync(path.join(root, "Cargo.lock"), "utf8");
const lockSha = crypto.createHash("sha256").update(lockText).digest("hex");

function toolVersion(cmd, cmdArgs) {
  try {
    return execFileSync(cmd, cmdArgs, { encoding: "utf8" }).trim().split(/\r?\n/)[0];
  } catch {
    return "unknown";
  }
}
function readVersion(relPath, pattern) {
  try {
    const text = fs.readFileSync(path.join(root, relPath), "utf8");
    const m = text.match(pattern);
    return m ? m[1] : "0.0.0";
  } catch {
    return "0.0.0";
  }
}
const appVersion = readVersion("src-tauri/tauri.conf.json", /"version"\s*:\s*"([^"]+)"/);
const setupVersion = readVersion("setup-tools/Cargo.toml", /^version\s*=\s*"([^"]+)"/m);

const components = packages.map((p) => {
  const comp = {
    type: "library",
    "bom-ref": `pkg:cargo/${p.name}@${p.version}`,
    name: p.name,
    version: p.version,
    licenses: p.license ? [{ expression: p.license }] : [],
    externalReferences: [],
    properties: [
      { name: "cargo:checksum", value: (p.checksum || "").replace(/^sha256:/, "") || "workspace/unpublished" },
    ],
  };
  if (p.repository) comp.externalReferences.push({ type: "vcs", url: p.repository });
  else if (p.homepage) comp.externalReferences.push({ type: "website", url: p.homepage });
  return comp;
});

// Workspace applications (first-party, not third-party dependencies).
components.push({
  type: "application",
  "bom-ref": `pkg:cargo/luma-setup-tools@${setupVersion}`,
  name: "luma-setup-tools",
  version: setupVersion,
  licenses: [{ expression: "MIT" }],
  properties: [{ name: "workspace-member", value: "true" }],
});

// Actual build artifacts present in dist/ with SHA-256 hashes.
const artifactProps = [];
const artifacts = [];
if (fs.existsSync(distDir)) {
  for (const name of fs.readdirSync(distDir).sort()) {
    if (name.toLowerCase() === "sbom.cdx.json" || name.toLowerCase().endsWith(".sig")) continue;
    const p = path.join(distDir, name);
    let stat;
    try { stat = fs.statSync(p); } catch { continue; }
    if (!stat.isFile()) continue;
    const sha = crypto.createHash("sha256").update(fs.readFileSync(p)).digest("hex");
    artifacts.push({ name, size: stat.size, sha256: sha });
    artifactProps.push({ name: `artifact:${name}:sha256`, value: sha });
    artifactProps.push({ name: `artifact:${name}:size`, value: String(stat.size) });
  }
}
const seed = crypto.createHash("sha256").update(lockSha + appVersion + artifacts.map((a) => a.name + a.sha256).join(",")).digest("hex");
const uuid = `${seed.slice(0, 8)}-${seed.slice(8, 12)}-5${seed.slice(13, 16)}-a${seed.slice(17, 20)}-${seed.slice(20, 32)}`;

const bom = {
  bomFormat: "CycloneDX",
  specVersion: "1.5",
  serialNumber: `urn:uuid:${uuid}`,
  version: 1,
  metadata: {
    timestamp: new Date().toISOString(),
    tools: {
      components: [
        { type: "application", name: "luma-overlay-generate-sbom", version: appVersion },
        { type: "application", name: "cargo", version: toolVersion("cargo", ["--version"]) },
        { type: "application", name: "rustc", version: toolVersion("rustc", ["--version"]) },
        { type: "application", name: "node", version: process.version },
      ],
    },
    component: {
      type: "application",
      name: "Luma Overlay",
      version: appVersion,
      licenses: [{ expression: "MIT" }],
      properties: [
        { name: "cargo-lock-sha256", value: lockSha },
        { name: "setup-tools-version", value: setupVersion },
        ...artifactProps,
      ],
    },
  },
  components,
  dependencies: [
    {
      ref: `Luma Overlay@${appVersion}`,
      dependsOn: components.map((c) => c["bom-ref"]),
    },
  ],
};

const target = path.join(distDir, "sbom.cdx.json");
fs.mkdirSync(path.dirname(target), { recursive: true });
fs.writeFileSync(target, JSON.stringify(bom, null, 2) + "\n", "utf8");
console.log(
  `Wrote ${path.relative(root, target)} (${components.length} components, ${artifacts.length} artifacts hashed, Cargo.lock ${lockSha.slice(0, 12)}…)`
);
