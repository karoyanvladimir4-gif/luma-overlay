"use strict";
// WCAG AA guard for the settings UI text tokens. Parses styles.css so a future
// palette tweak cannot silently drop secondary/tertiary text below 4.5:1.
const { test } = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");

const css = fs.readFileSync(path.join(__dirname, "..", "styles.css"), "utf8");

function tokens(selector) {
  const start = css.indexOf(selector + " {");
  assert.ok(start >= 0, `selector ${selector} not found in styles.css`);
  const end = css.indexOf("}", start);
  const body = css.slice(start, end);
  const out = {};
  for (const m of body.matchAll(/--([a-z0-9-]+):\s*(#[0-9a-fA-F]{6})\b/g)) out[m[1]] = m[2];
  return out;
}

function luminance(hex) {
  const channels = hex.replace("#", "").match(/../g).map((h) => parseInt(h, 16) / 255)
    .map((v) => (v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)));
  return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2];
}

function contrast(a, b) {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

const themes = [
  { name: "light", vars: tokens(":root"), backgrounds: ["surface", "bg", "surface-2", "sidebar"] },
  { name: "dark", vars: tokens('[data-theme="dark"]'), backgrounds: ["surface", "bg", "surface-2", "sidebar"] },
];

const textTokens = ["text-2", "text-3", "success", "warning", "danger"];

for (const theme of themes) {
  test(`${theme.name} theme text and status colours meet WCAG AA (4.5:1)`, () => {
    for (const bg of theme.backgrounds) {
      for (const fg of textTokens) {
        const value = contrast(theme.vars[fg], theme.vars[bg]);
        assert.ok(
          value >= 4.5,
          `${theme.name}: --${fg} (${theme.vars[fg]}) on --${bg} (${theme.vars[bg]}) = ${value.toFixed(2)}:1, need 4.5:1`
        );
      }
    }
  });
}
