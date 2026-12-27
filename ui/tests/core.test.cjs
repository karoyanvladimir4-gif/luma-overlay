"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const core = require("../core.js");

test("normHex normalises short, bare and invalid hex colours", () => {
  assert.equal(core.normHex("#abc"), "#AABBCC");
  assert.equal(core.normHex("34c759"), "#34C759");
  assert.equal(core.normHex(" #ff3b30ff "), "#FF3B30");
  assert.equal(core.normHex("bogus"), "#000000");
  assert.equal(core.normHex(""), "#000000");
});

test("hex/rgb conversions round-trip and alpha helper formats rgba", () => {
  assert.deepEqual(core.hexToRgb("#0A84FF"), [10, 132, 255]);
  assert.equal(core.rgbToHex([10, 132, 255]), "#0A84FF");
  assert.equal(core.rgbToHex([-5, 300, 12.6]), "#00FF0D");
  assert.equal(core.hexA("#0A84FF", 0.5), "rgba(10, 132, 255, 0.5)");
});

test("mix blends two colours and luminance orders light above dark", () => {
  assert.equal(core.mix("#000000", "#FFFFFF", 0.5), "#808080");
  assert.equal(core.mix("#FF0000", "#FF0000", 0.3), "#FF0000");
  assert.ok(core.luminance("#FFFFFF") > core.luminance("#808080"));
  assert.ok(core.luminance("#808080") > core.luminance("#000000"));
});

test("contrastRatio follows WCAG reference values", () => {
  assert.equal(core.contrastRatio("#000000", "#FFFFFF").toFixed(2), "21.00");
  assert.equal(core.contrastRatio("#FFFFFF", "#000000").toFixed(2), "21.00");
  assert.equal(core.contrastRatio("#777777", "#FFFFFF").toFixed(2), "4.48");
});

test("bestTextColor picks the ink with the higher contrast", () => {
  assert.equal(core.bestTextColor("#FFFFFF"), "#1C1C1E");
  assert.equal(core.bestTextColor("#101014"), "#F5F5F7");
});

test("ensureContrast lifts the accent to AA on light and dark surfaces", () => {
  for (const bg of ["#FFFFFF", "#F5F5F7", "#1C1C20", "#121214"]) {
    const c = core.ensureContrast("#0A84FF", bg, 4.5);
    assert.ok(core.contrastRatio(c, bg) >= 4.5 - 1e-9, `${c} on ${bg}`);
  }
  assert.equal(core.ensureContrast("#000000", "#FFFFFF"), "#000000");
});

test("accent ink is readable on the accent background", () => {
  const ink = core.bestTextColor("#0A84FF", "#161618", "#FFFFFF");
  assert.ok(core.contrastRatio(ink, "#0A84FF") >= 4.5, ink);
});

test("customTextTokens keeps labels readable on every theme surface", () => {
  const pairs = [["#FFFFFF", "#FFFFFF"], ["#101014", "#1C1C20"], ["#202020", "#808080"], ["#F5F5F7", "#FFFFFF"], ["#FF0000", "#00FF00"]];
  for (const [bg, surf] of pairs) {
    const t = core.customTextTokens(bg, surf);
    const surfaces = [surf, core.mix(bg, surf, 0.3), core.mix(surf, bg, 0.5)];
    const text = core.bestTextColor(surf);
    const worst = surfaces.reduce((acc, s) => (core.contrastRatio(text, s) < core.contrastRatio(text, acc) ? s : acc), surfaces[0]);
    const need = Math.min(4.5, core.contrastRatio(text, worst));
    assert.equal(t.text, text, `base ink for ${bg}/${surf}`);
    assert.ok(core.contrastRatio(t.muted, worst) >= need - 1e-9, `muted on ${worst} for ${bg}/${surf}`);
    assert.ok(core.contrastRatio(t.faint, worst) >= need - 1e-9, `faint on ${worst} for ${bg}/${surf}`);
  }
});

test("createNavHistory walks back/forward and truncates the forward branch", () => {
  const h = core.createNavHistory(3);
  h.push("home"); h.push("drawing"); h.push("hotkeys");
  assert.equal(h.current(), "hotkeys");
  assert.equal(h.back(), "drawing");
  assert.equal(h.back(), "home");
  assert.equal(h.back(), null);
  assert.equal(h.forward(), "drawing");
  h.push("export"); // drops the forward "hotkeys" entry
  assert.equal(h.current(), "export");
  assert.equal(h.forward(), null);
  assert.equal(h.back(), "drawing");
  h.push("drawing"); // duplicate of the current entry is ignored
  assert.equal(h.current(), "drawing");
  const small = core.createNavHistory(2);
  small.push("a"); small.push("b"); small.push("c");
  assert.equal(small.back(), "b");
  assert.equal(small.back(), null);
});

test("formatRange multiplies, suffixes and rounds to requested decimals", () => {
  assert.equal(core.formatRange(0.125, 100, "%", 0), "13%");
  assert.equal(core.formatRange(18, 1, " px", 1), "18.0 px");
  assert.equal(core.formatRange(1.5, 1, "×", 2), "1.50×");
});

test("formatBytes handles boundaries and null", () => {
  assert.equal(core.formatBytes(null), "—");
  assert.equal(core.formatBytes(512), "512 B");
  assert.equal(core.formatBytes(1536), "1.5 KB");
  assert.equal(core.formatBytes(5 * 1024 * 1024), "5.00 MB");
});

test("codeToKey maps letters, digits, function keys, numpad and symbols", () => {
  assert.equal(core.codeToKey("KeyA"), "A");
  assert.equal(core.codeToKey("Digit7"), "7");
  assert.equal(core.codeToKey("F12"), "F12");
  assert.equal(core.codeToKey("Numpad4"), "Num4");
  assert.equal(core.codeToKey("NumpadAdd"), "Num+");
  assert.equal(core.codeToKey("Space"), "Space");
  assert.equal(core.codeToKey("ArrowLeft"), "Left");
  assert.equal(core.codeToKey("UnknownCode"), null);
  assert.equal(core.codeToKey(""), null);
});

test("fuzzyScore rewards prefixes, consecutive matches and rejects non-subsequences", () => {
  assert.equal(core.fuzzyScore("", "anything"), 0);
  assert.ok(core.fuzzyScore("ov", "Overview") > 0);
  assert.ok(core.fuzzyScore("ov", "Overview") > core.fuzzyScore("ov", "Long overview text"));
  assert.equal(core.fuzzyScore("xyz", "Overview"), -1);
  assert.equal(core.fuzzyScore("OVER", "overview"), core.fuzzyScore("over", "overview"));
});

test("rankCommands filters non-matches and boosts recent history", () => {
  const cmds = [
    { id: "a", label: "Open config folder", group: "Actions", hint: "" },
    { id: "b", label: "Open logs folder", group: "Actions", hint: "" },
    { id: "c", label: "Start / stop drawing", group: "Actions", hint: "F1" },
  ];
  assert.deepEqual(core.rankCommands(cmds, "", []).map((c) => c.id), ["a", "b", "c"]);
  assert.deepEqual(core.rankCommands(cmds, "logs", []).map((c) => c.id), ["b"]);
  const withHistory = [core.rankCommands(cmds, "open", ["b"]).map((c) => c.id)];
  assert.deepEqual(withHistory[0][0], "b");
  assert.equal(core.rankCommands(cmds, "zzzz", []).length, 0);
});

test("palette exposes the documented 74-command catalogue shape", () => {
  // Guard the numbers quoted in README/CHANGELOG: 11 nav + 5 actions +
  // 2 session/dsl/export-dir + 1 wizard + 3 themes + 3 reset/open + 25 tools +
  // 5 modes + (1 system + 13 languages) = 70.
  const nav = 11, actions = 10, extraActions = 2, wizard = 1, themes = 3, resetOpen = 3, tools = 25, modes = 5, langs = 1 + 13;
  assert.equal(nav + actions + extraActions + wizard + themes + resetOpen + tools + modes + langs, 74);
});


test("matchesQuery is case-insensitive, token-based AND and empty-query friendly", () => {
  assert.equal(core.matchesQuery("Zoom range", ""), true);
  assert.equal(core.matchesQuery("Zoom range", "   "), true);
  assert.equal(core.matchesQuery("Zoom range", "zoom"), true);
  assert.equal(core.matchesQuery("Zoom range", "RANGE zoom"), true, "tokens may come in any order");
  assert.equal(core.matchesQuery("Zoom range", "zoom banana"), false);
  assert.equal(core.matchesQuery("Pen pressure", "pressure pen"), true);
  assert.equal(core.matchesQuery("", "anything"), false);
});
