# Product

<!-- impeccable:product-schema 1 -->

## Platform

Windows desktop (Tauri 2 / WebView2 settings window + native Win32 overlay)

## Stack

Existing static HTML/CSS/JS settings UI (`ui/index.html`, `ui/styles.css`, `ui/app.js`, `ui/core.js`, `ui/icons.js`) rendered by Tauri 2 / WebView2; Rust backend in `src-tauri`.

## Users

People who draw over other Windows applications during calls, reviews, lessons, design critiques and support sessions. They open the settings window occasionally to configure hotkeys, drawing defaults, overlay behavior, appearance, performance and export; they spend most of their time in the overlay itself.

## Product Purpose

Luma Overlay is a native Windows drawing overlay. Hold or toggle a shortcut, annotate anything on screen with pen, shapes, text, markers, spotlight and laser, then hide the layer without leaving the underlying app. The settings window must make that setup fast, legible and trustworthy. Success means the user can find and change a setting in seconds and return to drawing with confidence.

## Positioning

A local-first, native Rust drawing layer over every Windows app, with a focused settings surface that stays out of the way. No account, telemetry or web dependency for the overlay; every control is explicit and reversible.

## Operating Context

Windows 10/11 x64 desktops and laptops, often with one or more monitors, keyboard shortcuts, graphics tablets and tight memory budgets. The settings window sits beside a live overlay that can be toggled from a global hotkey at any moment. Users scan dense configuration pages, record shortcuts, adjust drawing defaults, preview exports and copy diagnostics.

## Capabilities and Constraints

- Eleven settings pages: Overview, General, Language, Overlay, Drawing, Mouse & Touchpad, Hotkeys, Appearance, Performance, Export, Advanced.
- 13 interface languages, including English, Russian, Armenian, German, French, Spanish, Italian, Portuguese, Polish, Turkish, Simplified Chinese, Japanese and Korean.
- Light, dark, system and custom themes; user-selectable accent colour; interface scale, icon scale, radius, animation speed and reduced-motion support.
- Static assets only: no bundler, no runtime network requests, strict CSP and self-hosted fonts only.
- All existing DOM hooks, data attributes, ARIA contracts, save queue, hotkey recording, export preview, wizard, command palette and diagnostics behaviour must remain intact.
- UI must remain usable at compact widths (`eff-narrow`, `eff-compact`) and with Windows display scaling.

## Brand Commitments

Product name: Luma Overlay. Local-first, precise, calm, quietly crafted. Avoid generic AI-interface signalling: no purple gradients, no cream-serif landing-page look, no identical soft-shadow card grids, no all-caps eyebrow labels.

## Evidence on Hand

Existing UI source, localization catalogues (880 keys per language), screenshots in `docs/screenshots/`, UI contracts in `ui/tests/`, and the audit scripts under `scripts/`.

## Product Principles

1. The task comes first: every control stays where a Windows user expects it, but the composition carries a distinct point of view.
2. One visual language across all pages: settings, dialogs, wizard, palette, toasts and empty states share the same material world.
3. Precision over decoration: structure, typography and state feedback earn every pixel; no ornamental gradients or filler chrome.
4. Calm under pressure: accessible contrast, clear focus states, reduced-motion support and legible density on small screens.
5. Never break the contract: preserve every existing function, label key, ARIA hook and test expectation while evolving the look.

## Accessibility & Inclusion

WCAG AA contrast for body and secondary text on every theme surface; visible keyboard focus rings; semantic roles and live regions preserved; reduced-motion preference respected; layouts reflow at effective widths down to compact windows; translations and long localized strings must wrap without clipping.
