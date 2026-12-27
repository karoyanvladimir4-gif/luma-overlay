// 1.2.0 quick-action toolbar settings: contract checks for the Appearance page
// and the 13 locale catalogues.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.join(__dirname, "..", "..");
const UI = path.join(ROOT, "ui", "app.js");
const LOCALES = path.join(ROOT, "locales");
const CODES = ["en", "ru", "hy", "de", "fr", "es", "it", "pt", "pl", "tr", "ja", "ko", "zh-CN"];

test("1.2.0: Appearance exposes the quick-actions and font-size toolbar switches", () => {
  const js = fs.readFileSync(UI, "utf8");
  assert.match(js, /appearance\.toolbar_show_actions/);
  assert.match(js, /appearance\.toolbar_show_font_controls/);
  assert.match(js, /Quick actions button/);
  assert.match(js, /Font size controls on toolbar/);
});

test("1.2.0 tablet: Drawing exposes the stylus switches with localized labels", () => {
  const js = fs.readFileSync(UI, "utf8");
  const en = JSON.parse(fs.readFileSync(path.join(LOCALES, "en.json"), "utf8"));
  for (const field of ["pen_eraser_tip", "pen_barrel_pan", "pen_tilt_enabled", "pen_palm_rejection"]) {
    assert.match(js, new RegExp("drawing\\." + field), `app.js binds drawing.${field}`);
  }
  for (const key of [
    "Pen eraser tip",
    "Pen barrel button pans",
    "Pen tilt widens strokes",
    "Palm rejection",
  ]) {
    assert.ok(key in en, `en.json has "${key}"`);
    assert.ok(en[key].length > 0);
  }
  // The Text size slider covers the same 8–300 px range as the toolbar slider.
  assert.match(js, /rangeHtml\("drawing\.font_size", \{ min: 8, max: 300,/);
});

test("1.2.0: quick-action setting strings exist in all 13 locales", () => {
  const en = JSON.parse(fs.readFileSync(path.join(LOCALES, "en.json"), "utf8"));
  const keys = Object.keys(en).filter((k) =>
    [
      "Quick actions button",
      "Font size controls on toolbar",
      "Show the Quick actions button in the toolbar. It opens one-click text style, font size, helper, selection and view actions.",
      "Show A\u2212 and A+ buttons directly on the toolbar to change the text size while you annotate.",
    ].includes(k)
  );
  assert.equal(keys.length, 4, "all 4 new setting strings are in en.json");
  for (const code of CODES) {
    const loc = JSON.parse(fs.readFileSync(path.join(LOCALES, code + ".json"), "utf8"));
    const enKeys = Object.keys(en).sort();
    assert.deepEqual(Object.keys(loc).sort(), enKeys, `${code}.json key set matches en.json`);
    for (const k of keys) {
      assert.equal(typeof loc[k], "string", `${code}.${k} is a string`);
      assert.ok(loc[k].trim().length > 0, `${code}.${k} is not empty`);
      if (code !== "en" && !["ja", "ko", "zh-CN"].includes(code)) {
        assert.notEqual(loc[k], en[k], `${code}.${k} is translated`);
      }
    }
  }
});
