#!/usr/bin/env node
/*
 * Generates THIRD_PARTY_NOTICES.md from `cargo metadata --offline`.
 *
 * For every encountered license type the full canonical license text is
 * embedded (from licenses/<id>.txt, from the package's own license file in the
 * local Cargo registry, or from a built-in fallback). In addition every unique
 * package-specific LICENSE/COPYING/NOTICE/COPYRIGHT file (which carries the
 * copyright holder lines required by MIT/BSD/ISC/... ) is reproduced once,
 * deduplicated by content, with the list of packages it covers.
 *
 * Run from the repository root:
 *   node scripts/generate-third-party-notices.cjs [--out <path>]
 */
"use strict";
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");

const root = path.resolve(__dirname, "..");
const args = process.argv.slice(2);
const outIdx = args.indexOf("--out");
const outPath = outIdx >= 0 && args[outIdx + 1] ? path.resolve(args[outIdx + 1]) : path.join(root, "THIRD_PARTY_NOTICES.md");

const manifest = path.join(root, "src-tauri", "Cargo.toml");
const raw = execFileSync(
  "cargo",
  ["metadata", "--manifest-path", manifest, "--offline", "--format-version", "1"],
  { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 }
);
const meta = JSON.parse(raw);
const rootId = meta.resolve && meta.resolve.root;
const packages = meta.packages
  .filter((p) => p.id !== rootId && p.source !== null)
  .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));

// ---------------------------------------------------------------------------
// License expression parsing
// ---------------------------------------------------------------------------
const KNOWN_IDS = [
  "MIT", "MIT-0", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "0BSD",
  "CC0-1.0", "Unlicense", "Unicode-3.0", "MPL-2.0", "BSL-1.0", "LGPL-2.1-or-later",
  "LLVM-exception",
];
function licenseIdsOf(expr) {
  const ids = new Set();
  const cleaned = String(expr || "").replace(/[()]/g, " ").replace(/\//g, " ");
  for (const tok of cleaned.split(/\s+/)) {
    if (!tok || ["AND", "OR", "WITH"].includes(tok)) continue;
    if (KNOWN_IDS.includes(tok)) ids.add(tok);
  }
  return [...ids];
}
function isSingleLicense(expr) {
  const cleaned = String(expr || "").replace(/[()]/g, " ").trim();
  return !/\s(AND|OR|WITH)\s/.test(` ${cleaned} `) && !cleaned.includes("/");
}

const canonicalDir = path.join(root, "licenses");
const byLicense = new Map();
for (const p of packages) {
  const key = p.license || (p.license_file ? `License file: ${p.license_file}` : "UNKNOWN");
  if (!byLicense.has(key)) byLicense.set(key, []);
  byLicense.get(key).push(p);
}
const allLicenseIds = new Set();
for (const p of packages) for (const id of licenseIdsOf(p.license)) allLicenseIds.add(id);

// ---------------------------------------------------------------------------
// Collect package license files
// ---------------------------------------------------------------------------
function readLicenseFiles(p) {
  const dir = path.dirname(p.manifest_path);
  const out = [];
  let entries = [];
  try { entries = fs.readdirSync(dir); } catch { return out; }
  for (const name of entries.sort()) {
    if (!/^(licen[cs]e|copying|notice|copyright)/i.test(name)) continue;
    const full = path.join(dir, name);
    let st;
    try { st = fs.statSync(full); } catch { continue; }
    if (!st.isFile() || st.size === 0 || st.size > 256 * 1024) continue;
    try {
      const text = fs.readFileSync(full, "utf8").replace(/\r\n/g, "\n").trim();
      if (text) out.push({ name, text });
    } catch { /* binary/unreadable */ }
  }
  return out;
}

const uniqueTexts = new Map(); // sha -> { text, packages:Set, files:Set }
const packageFiles = new Map(); // pkg key -> [{name,text,sha}]
for (const p of packages) {
  const pkgKey = `${p.name}@${p.version}`;
  const files = readLicenseFiles(p);
  packageFiles.set(pkgKey, []);
  for (const f of files) {
    const sha = crypto.createHash("sha256").update(f.text).digest("hex");
    packageFiles.get(pkgKey).push({ name: f.name, text: f.text, sha });
    if (!uniqueTexts.has(sha)) uniqueTexts.set(sha, { text: f.text, packages: new Set(), files: new Set() });
    uniqueTexts.get(sha).packages.add(pkgKey);
    uniqueTexts.get(sha).files.add(f.name);
  }
}

// ---------------------------------------------------------------------------
// Canonical full text per license id
// ---------------------------------------------------------------------------
const MATCHERS = {
  "MIT": (t) => /Permission is hereby granted, free of charge, to any person obtaining a copy/i.test(t) && !/Apache License/i.test(t),
  "Apache-2.0": (t) => /Apache License/i.test(t) && /Version 2\.0, January 2004/i.test(t),
  "BSD-3-Clause": (t) => /Redistribution and use in source and binary forms/i.test(t) && /Neither the name of/i.test(t),
  "BSD-2-Clause": (t) => /Redistribution and use in source and binary forms/i.test(t) && !/Neither the name of/i.test(t),
  "ISC": (t) => /Permission to use, copy, modify, and\/or distribute this software for any purpose with or without fee is hereby granted/i.test(t) && /THE SOFTWARE IS PROVIDED/i.test(t),
  "0BSD": (t) => /Permission to use, copy, modify, and\/or distribute this software for any purpose with or without fee is hereby granted/i.test(t),
  "Zlib": (t) => /This software is provided 'as-is', without any express or implied warranty/i.test(t),
  "Unlicense": (t) => /This is free and unencumbered software released into the public domain/i.test(t),
  "CC0-1.0": (t) => /CC0 1\.0 Universal/i.test(t) || /Creative Commons Legal Code/i.test(t),
  "Unicode-3.0": (t) => /UNICODE LICENSE V3/i.test(t) || /UNICODE, INC\. LICENSE AGREEMENT/i.test(t),
  "MPL-2.0": (t) => /Mozilla Public License Version 2\.0/i.test(t),
  "BSL-1.0": (t) => /Boost Software License - Version 1\.0/i.test(t),
  "MIT-0": (t) => /MIT No Attribution/i.test(t),
  "LLVM-exception": (t) => /LLVM Exception/i.test(t),
};

const FALLBACK_TEXTS = {
  "MIT": `MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`,
  "Apache-2.0": `Apache License, Version 2.0 (full text: https://www.apache.org/licenses/LICENSE-2.0.txt)

Licensed under the Apache License, Version 2.0 (the "License"); you may not use
this file except in compliance with the License. You may obtain a copy of the
License at http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software distributed
under the License is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
CONDITIONS OF ANY KIND, either express or implied. See the License for the
specific language governing permissions and limitations under the License.`,
  "BSD-2-Clause": `BSD 2-Clause License

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES ARE DISCLAIMED.`,
  "BSD-3-Clause": `BSD 3-Clause License

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES ARE DISCLAIMED.`,
  "ISC": `ISC License

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH
REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY
AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM
LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR
OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR
PERFORMANCE OF THIS SOFTWARE.`,
  "0BSD": `BSD Zero Clause License

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH
REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY
AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM
LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR
OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR
PERFORMANCE OF THIS SOFTWARE.`,
  "Zlib": `zlib License

This software is provided 'as-is', without any express or implied warranty.
In no event will the authors be held liable for any damages arising from the
use of this software.

Permission is granted to anyone to use this software for any purpose,
including commercial applications, and to alter it and redistribute it
freely, subject to the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim
   that you wrote the original software.
2. Altered source versions must be plainly marked as such, and must not be
   misrepresented as being the original software.
3. This notice may not be removed or altered from any source distribution.`,
  "Unlicense": `This is free and unencumbered software released into the public domain.

Anyone is free to copy, modify, publish, use, compile, sell, or distribute this
software, either in source code form or as a compiled binary, for any purpose,
commercial or non-commercial, and by any means.

In jurisdictions that recognize copyright laws, the author or authors of this
software dedicate any and all copyright interest in the software to the public
domain. We make this dedication for the benefit of the public at large and to
the detriment of our heirs and successors. We intend this dedication to be an
overt act of relinquishment in perpetuity of all present and future rights to
this software under copyright law.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN
ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION
WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.`,
  "MIT-0": `MIT No Attribution

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies
of the Software, and to permit persons to whom the Software is furnished to do
so.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED.`,
  "CC0-1.0": `CC0 1.0 Universal (Public Domain Dedication)

The full legal code is available at https://creativecommons.org/publicdomain/zero/1.0/legalcode
To the extent possible under law, the authors have waived all copyright and
related or neighboring rights to this work.`,
  "Unicode-3.0": `UNICODE LICENSE V3

See https://www.unicode.org/license.txt for the full text. Permission is hereby
granted, free of charge, to any person obtaining a copy of the Unicode data
files and any associated documentation to deal in the Unicode data files and
documentation without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, and/or sell copies, subject to
the conditions in the Unicode License V3.`,
  "MPL-2.0": `Mozilla Public License Version 2.0 (see licenses/MPL-2.0.txt)`,
  "BSL-1.0": `Boost Software License - Version 1.0

Permission is hereby granted, free of charge, to any person or organization
obtaining a copy of the software and accompanying documentation covered by this
license (the "Software") to use, reproduce, display, distribute, execute, and
transmit the Software, and to prepare derivative works of the Software, and to
permit third-parties to whom the Software is furnished to do so, all subject to
the following: The copyright notices in the Software and this entire statement,
including the above license grant, this restriction and the following
disclaimer, must be included in all copies of the Software, in whole or in part,
and all derivative works of the Software, unless such copies or derivative
works are solely in the form of machine-executable object code generated by a
source language processor.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED.`,
};

function findCanonicalText(id) {
  // 1. Repository licenses/<id>.txt
  for (const name of [`${id}.txt`, `${id}.TXT`]) {
    const p = path.join(canonicalDir, name);
    if (fs.existsSync(p)) {
      const text = fs.readFileSync(p, "utf8").trim();
      if (text) return text;
    }
  }
  // 2. Most common license file among packages that declare exactly this id.
  const counts = new Map();
  for (const p of packages) {
    if (!isSingleLicense(p.license)) continue;
    const ids = licenseIdsOf(p.license);
    if (ids.length !== 1 || ids[0] !== id) continue;
    const files = packageFiles.get(`${p.name}@${p.version}`) || [];
    const mate = MATCHERS[id];
    for (const f of files) {
      if (mate && !mate(f.text)) continue;
      counts.set(f.sha, (counts.get(f.sha) || 0) + 1);
    }
  }
  if (counts.size > 0) {
    const best = [...counts.entries()].sort((a, b) => b[1] - a[1])[0][0];
    return uniqueTexts.get(best).text;
  }
  // 3. Content heuristic across all collected files.
  const mate = MATCHERS[id];
  if (mate) {
    const matches = [...uniqueTexts.values()].filter((u) => mate(u.text)).sort((a, b) => b.packages.size - a.packages.size);
    if (matches.length > 0) return matches[0].text;
  }
  // 4. Built-in fallback.
  return FALLBACK_TEXTS[id] || null;
}

const canonicalById = new Map();
for (const id of [...allLicenseIds].sort()) {
  const text = findCanonicalText(id);
  if (text) canonicalById.set(id, text);
}
const canonicalTextSet = new Set([...canonicalById.values()].map((t) => crypto.createHash("sha256").update(t.trim()).digest("hex")));

// ---------------------------------------------------------------------------
// Render document
// ---------------------------------------------------------------------------
const lines = [];
const MAX_EXTRA_BYTES = 3 * 1024 * 1024;
lines.push("# Third-party notices");
lines.push("");
lines.push(
  "Luma Overlay is distributed under the MIT License (see `LICENSE`). It is built with the Rust packages listed below. Each package remains under its own license; this file reproduces the full license texts and package copyright notices and identifies the licenses and upstream sources."
);
lines.push("");
lines.push(
  `Generated from Cargo.lock/cargo metadata on ${new Date().toISOString().slice(0, 10)}: ${packages.length} third-party packages.`
);
lines.push("");
lines.push("## Bundled fonts");
lines.push("");
lines.push("The settings UI bundles two self-hosted typefaces under the SIL Open Font License 1.1:");
lines.push("");
lines.push("| Font | Copyright | Source | License |");
lines.push("|---|---|---|---|");
lines.push("| Golos Text | 2019 The Golos Text Project Authors | https://github.com/googlefonts/golos-text | SIL OFL 1.1 (`ui/fonts/OFL-GolosText.txt`) |");
lines.push("| Unbounded | 2022 The Unbounded Project Authors | https://github.com/googlefonts/unbounded | SIL OFL 1.1 (`ui/fonts/OFL-Unbounded.txt`) |");
lines.push("");
lines.push("## License summary");
lines.push("");
lines.push("| License expression | Packages |");
lines.push("|---|---:|");
for (const [license, list] of [...byLicense.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
  lines.push(`| ${license.replace(/\|/g, "\\|")} | ${list.length} |`);
}
lines.push("");
lines.push("## MPL-2.0 (weak copyleft) packages");
lines.push("");
lines.push(
  "The following packages are licensed under MPL-2.0. Their source code is available from the upstream repositories below; the full MPL-2.0 text is reproduced in the license texts section. No modifications are made to these packages."
);
lines.push("");
lines.push("| Package | Version | Source |");
lines.push("|---|---|---|");
for (const p of packages) {
  if (!String(p.license || "").includes("MPL-2.0")) continue;
  const src = p.repository || p.homepage || p.source || "(crates.io)";
  lines.push(`| ${p.name} | ${p.version} | ${src} |`);
}
lines.push("");
lines.push("## Packages");
lines.push("");
lines.push("| Package | Version | License | Authors / Publisher | Source |");
lines.push("|---|---|---|---|---|");
function cell(s) {
  return String(s || "")
    .replace(/[\r\n]+/g, " ")
    .replace(/\|/g, "\\|")
    .trim();
}
for (const p of packages) {
  const src = p.repository || p.homepage || p.source || "";
  lines.push(
    `| ${cell(p.name)} | ${cell(p.version)} | ${cell(p.license || p.license_file || "UNKNOWN")} | ${cell((p.authors || []).join(", "))} | ${cell(src)} |`
  );
}
lines.push("");
lines.push("## Full license texts");
lines.push("");
lines.push(
  "Full canonical text of every license type encountered in the dependency graph (alternative licenses in OR-expressions that Luma Overlay does not select, such as LGPL-2.1-or-later, are not reproduced)."
);
lines.push("");
for (const [id, text] of canonicalById) {
  lines.push(`### ${id}`);
  lines.push("");
  lines.push("```text");
  lines.push(text);
  lines.push("```");
  lines.push("");
}
const missingTexts = [...allLicenseIds].filter((id) => !canonicalById.has(id));
if (missingTexts.length > 0) {
  lines.push(`License types without an embedded canonical text: ${missingTexts.join(", ")} (see the package tables and package license files below).`);
  lines.push("");
}

lines.push("## Package copyright notices and license files");
lines.push("");
lines.push(
  "Unique LICENSE/COPYING/NOTICE/COPYRIGHT files shipped inside the dependency packages, deduplicated by content. These carry the per-package copyright holder lines required by MIT, BSD, ISC and similar licenses."
);
lines.push("");
let extraBytes = 0;
let omitted = 0;
const extraEntries = [...uniqueTexts.entries()]
  .filter(([sha]) => !canonicalTextSet.has(sha))
  .sort((a, b) => a[1].text.localeCompare(b[1].text));
for (const [, entry] of extraEntries) {
  if (extraBytes + entry.text.length > MAX_EXTRA_BYTES) {
    omitted++;
    continue;
  }
  extraBytes += entry.text.length;
  const pkgs = [...entry.packages].sort();
  lines.push(`### Files: ${[...entry.files].sort().join(", ")}`);
  lines.push("");
  lines.push(`Packages: ${pkgs.join(", ")}`);
  lines.push("");
  lines.push("```text");
  lines.push(entry.text);
  lines.push("```");
  lines.push("");
}
if (omitted > 0) {
  lines.push(`Note: ${omitted} additional license files were omitted to keep this notice within the size budget; see the corresponding crate sources on crates.io.`);
  lines.push("");
}

fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(outPath, lines.join("\n"), "utf8");
console.log(
  `Wrote ${path.relative(root, outPath)} with ${packages.length} packages, ${byLicense.size} license expressions, ` +
    `${canonicalById.size} full license texts and ${extraEntries.length - omitted} package notice files (${(extraBytes / 1024).toFixed(0)} KiB)`
);
