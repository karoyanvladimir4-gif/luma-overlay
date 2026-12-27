# Design

## World

**Draft Light — a drafting-table studio for an ink-on-light tool.**

Luma is a transparent ink layer over other windows. The settings surface borrows its visual language from a drafting table at the moment a mark is made: cool mineral paper, deep pine worktops, porcelain sheets, graphite-ink typography, and a single highlighter-lime registration mark. Functional accents still come from the user's chosen accent colour; lime is the brand's hand-made signature, used for registration marks, the logo tile and active state sparks, never as a wash.

The world avoids both default poles: it is not the warm-cream serif landing page, and it is not a near-black neon dashboard. It is an operate-mode studio: restrained, precise, slightly tactile, with one authored visual motif — an overlay sketch drawn on a dotted grid behind the Overview hero.

## Tokens

### Light theme (default)

| Role | Value |
|---|---|
| Canvas | `#E7ECEA` mineral mist |
| Sheet | `#FBFCF9` porcelain |
| Raised sheet | `#F1F4F1` |
| Recessed | `#E3E9E5` |
| Ink | `#14211F` |
| Secondary ink | `#4B5D59` |
| Tertiary ink | `#586B66` |
| Workbench / sidebar / hero | `#102024` deep pine |
| Workbench ink | `#F1F7F4` |
| Workbench muted | `#9FB6B0` |
| Highlighter mark | `#DDF25A` |
| Persimmon pin | `#FF6B45` |
| Success / warning / danger | `#1B6B46` / `#8A5300` / `#A82A24` |
| Border | `rgba(10, 35, 32, 0.11)` |

### Dark theme

| Role | Value |
|---|---|
| Canvas | `#0C1414` |
| Sheet | `#142020` |
| Raised sheet | `#1B2A29` |
| Recessed | `#243635` |
| Ink | `#F2F7F4` |
| Secondary ink | `#B2C6C0` |
| Tertiary ink | `#9AB1AA` |
| Workbench / sidebar / hero | `#091011` |
| Highlighter mark | `#DDF25A` |
| Success / warning / danger | `#5FD08E` / `#F5B95A` / `#FF8078` |

Accent colour is user-configurable (default `#0A84FF`). Accent text (`--accent-text`) is solved in `applyTheme()` for WCAG AA against the sheet, the page canvas and the translucent accent tints used by selected controls; primary buttons keep the raw accent with computed ink.
Custom themes keep the deep-pine workbench sidebar (pale custom backgrounds only tint the canvas/sheets); secondary and tertiary ink are derived for AA on the darkest of the custom surfaces.

### Typography

- **Display / brand / page titles:** Unbounded (self-hosted variable, Latin + Cyrillic, 600–700, tight tracking).
- **Interface / body:** Golos Text (self-hosted variable, Latin + Cyrillic, 400–750). Workhorse for labels, descriptions, controls and dense settings.
- **Data / paths / code only:** Cascadia Mono / Consolas fallback; never used as decorative costume.
- Fallbacks for Armenian, CJK and missing glyphs use installed Windows families.
- Fixed scale: page title 29px (25px compact), card title 14px, body 13.5–14px, description 12.6px, labels 11.5–12px, functional text never below 11px, running text never below 12px. No fluid display headings.

### Layout & surface rules

- Sidebar: 248px deep pine workbench; navigation uses quiet icon + label rows with a raised pine active state; no one-sided accent bars.
- Main: mineral canvas with a faint registration dot grid; sheets are porcelain with a 1px ink border, subtle raised shadow and `calc(var(--radius) + 3px)` corners. No nested cards.
- Section labels: strong sentence-case ink label preceded by a small lime registration diamond; no uppercase eyebrows, no numbered markers unless the content is a sequence.
- Overview hero: a single authored dark-pine slab with a dotted grid and a hand-drawn overlay sketch; primary CTA is the user's accent, hero segmented controls pick up the lime mark.
- Controls: switches, segmented controls, sliders, colour swatches and keycaps share chamfered/rounded tactile forms with crisp borders and clear hover/active/focus states.
- Reading measure: row descriptions and notes cap at 60ch; the Overview mouse-mode picker is a 3-column grid so longer localized labels never break mid-word. At ≤1060px effective width the hero deck reflows to two structural rows (activation + shortcut, then display) and rows wrap their controls below the text.
- Motion: one page-enter transition (180–220ms), state feedback 120–180ms, reduced-motion override preserved. No scattered entrance animations.
- Modals, wizard, palette and toasts reuse the same sheet/ink/lime vocabulary; wizard and hero share the dark workbench header.

## Principles

1. The workbench (sidebar/hero) is deep pine; the working sheet is porcelain. This contrast frames the task and gives every page a recognizable silhouette.
2. Highlighter lime marks ownership and state, never decoration: registration diamonds, logo tile, hero active controls, success sparks.
3. Typography does the hierarchy: Unbounded titles, Golos Text body, generous leading, no all-caps labels or gradient text.
4. Every control has default, hover, active, focus-visible, disabled and error/warning states in the same vocabulary.
5. Keep dense settings scannable at 820px effective width; reflow rows and grids as structural breakpoints, not fluid type.
