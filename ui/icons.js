// Luma UI icon set — hand-drawn 24×24 line icons rendered as inline SVG.
// Stroke/fill inherit `currentColor`; stroke width is consistent across the UI.
(function () {
  const I = {
    logo: `<rect x="2.5" y="2.5" width="19" height="19" rx="5.2" fill="currentColor" stroke="none"/><path d="M7 15.6c1.6-4.6 4-1.4 5.6-4.2 1.1-1.9 2.3-2.1 4.2-3.2" fill="none" stroke="var(--logo-ink,#fff)" stroke-width="2.2" stroke-linecap="round"/><circle cx="16.8" cy="8.3" r="2" fill="var(--logo-dot,#3B9EFF)" stroke="none"/>`,
    home: `<path d="M4 10.6 12 4l8 6.6V19a1.4 1.4 0 0 1-1.4 1.4H5.4A1.4 1.4 0 0 1 4 19z"/><path d="M9.4 20.4v-6h5.2v6"/>`,
    sliders: `<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2.2"/><circle cx="9" cy="17" r="2.2"/>`,
    globe: `<circle cx="12" cy="12" r="8.4"/><path d="M3.6 12h16.8M12 3.6c2.9 2.7 2.9 14.1 0 16.8M12 3.6c-2.9 2.7-2.9 14.1 0 16.8"/>`,
    layers: `<path d="M12 3.6 3.6 8.2 12 12.8l8.4-4.6z"/><path d="m3.6 12.4 8.4 4.6 8.4-4.6"/><path d="m3.6 16.4 8.4 4.6 8.4-4.6"/>`,
    pen: `<path d="M4.2 19.8 5.8 14.6 15.6 4.8l3.6 3.6-9.8 9.8z"/><path d="m5.8 14.6 3.6 3.6"/><circle cx="4.6" cy="19.4" r="1.1" fill="currentColor" stroke="none"/>`,
    pencil: `<path d="M3.8 20.2 4.9 16 16 4.8l3.2 3.2L8.1 19.1z"/><path d="m14.2 6.6 3.2 3.2M4.9 16l3.2 3.1"/>`,
    brush: `<path d="M11.4 12.9c-4.2-.3-7.4 3.1-7.4 7.3 4.4 0 7.8-3.2 7.4-7.3z" fill="currentColor" stroke="none"/><path d="m12.6 11.7 7-7.1"/><path d="m10.8 12.2 2.2 2.2"/>`,
    highlighter: `<path d="M3.6 20.5 5.1 15.2l4.4 4.3-4.6 1.2z" fill="currentColor" stroke="none"/><path d="m9.2 14.8 7-7 3 3-7 7z"/><path d="m7.2 13 4.2 4.2"/>`,
    marker: `<path d="m9.6 15.4 6.8-6.8 3 3-6.8 6.8z"/><path d="m6 19 2.2-2.2" stroke-width="3"/><path d="m7.6 13.4 3.4 3.4"/>`,
    eraser: `<path d="M3.6 15.2 13 5.8l7.2 7.2-7.6 7.6H6.8z"/><path d="m9.3 9.5 7.2 7.2M12.6 20.6H20"/>`,
    line: `<path d="M5.5 18.5 18.5 5.5"/><circle cx="5.5" cy="18.5" r="1.4" fill="currentColor" stroke="none"/><circle cx="18.5" cy="5.5" r="1.4" fill="currentColor" stroke="none"/>`,
    arrow: `<path d="M5.5 18.5 18 6"/><path d="M11.2 5.4h7.4v7.4"/>`,
    doubleArrow: `<path d="M7.2 16.8 16.8 7.2"/><path d="M10.8 5.6h7.6v7.6M13.2 18.4H5.6V10.8"/>`,
    rect: `<rect x="4" y="5.2" width="16" height="13.6" rx="1.6"/>`,
    roundedRect: `<rect x="4" y="5.2" width="16" height="13.6" rx="4.6"/>`,
    circleShape: `<circle cx="12" cy="12" r="8.2"/>`,
    ellipse: `<ellipse cx="12" cy="12" rx="8.6" ry="6.2"/>`,
    triangle: `<path d="M12 4.4 20.4 19.4H3.6z"/>`,
    polygon: `<path d="M12 3.4 19.5 7.7v8.6L12 20.6 4.5 16.3V7.7z"/>`,
    freeform: `<path d="M4 13.8 6.8 7l5 3.8L16.4 5 20 11l-3.8 8.2-7.4-1.6z"/>`,
    text: `<path d="M5 5.6h14M12 5.6v13.6M8.6 19.2h6.8"/>`,
    sticky: `<path d="M7 4h10a3 3 0 0 1 3 3v6.6L14.6 20H7a3 3 0 0 1-3-3V7a3 3 0 0 1 3-3z"/><path d="M14.4 20v-4.8H20"/><path d="M7.6 9h5M7.6 12.4h6.8"/>`,
    markerNumber: `<circle cx="12" cy="12" r="8.5"/><path d="m9.8 10.2 2.4-2.2v8.2M9.6 16.2h5.2"/>`,
    laser: `<circle cx="15.6" cy="8.4" r="2.6" fill="currentColor" stroke="none"/><path d="M4.2 19.8 11.4 12.6M19.8 4.2v2.2M20.2 12.6l-2.2-.4M11.4 3.8l.6 2.2"/>`,
    spotlight: `<circle cx="12" cy="12" r="4.4"/><path d="M12 2.8v2.4M12 18.8v2.4M2.8 12h2.4M18.8 12h2.4M5.5 5.5l1.7 1.7M16.8 16.8l1.7 1.7M18.5 5.5l-1.7 1.7M7.2 16.8l-1.7 1.7"/>`,
    ruler: `<path d="M3.6 15.4 15.4 3.6l5 5L8.6 20.4z"/><path d="m6.4 16.6 2 2M9.4 13.6l2 2M12.4 10.6l2 2"/>`,
    eyedropper: `<path d="M3.6 20.4 4.6 16.4 13.6 7.4l3 3-9 9z"/><circle cx="17" cy="7" r="2.8" fill="currentColor" stroke="none"/><path d="m12.2 6.8 5 5"/>`,
    screenshot: `<path d="M8.4 4.2H4.2v4.2M15.6 4.2h4.2v4.2M19.8 15.6v4.2h-4.2M8.4 19.8H4.2v-4.2M12 8.8v6.4M8.8 12h6.4"/>`,
    select: `<path d="M5 3.2v16l4.3-4 3 5.8 2.6-1.3-3-5.6 5.4-.3z" fill="currentColor" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/>`,
    undo: `<path d="M8.6 7.4 4 12l4.6 4.6"/><path d="M4.2 12c4-5.4 13.8-4.8 15-2.4 1.6 3.2-.4 8.6-5.2 10"/>`,
    redo: `<path d="M15.4 7.4 20 12l-4.6 4.6"/><path d="M19.8 12c-4-5.4-13.8-4.8-15-2.4-1.6 3.2.4 8.6 5.2 10"/>`,
    trash: `<path d="M4.4 7h15.2M9.4 7V4.4h5.2V7"/><path d="M6.4 7 7.4 20h9.2l1-13"/><path d="M10.2 10.6 10.6 16.8M13.8 10.6 13.4 16.8"/>`,
    export: `<path d="M12 3.4v11M7.4 10.2 12 14.8l4.6-4.6"/><path d="M4.4 15.2v4.4h15.2v-4.4"/>`,
    play: `<path d="M8 5.2v13.6L19 12z" fill="currentColor" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/>`,
    stop: `<rect x="6.4" y="6.4" width="11.2" height="11.2" rx="2.2" fill="currentColor" stroke="none"/>`,
    copy: `<rect x="8.4" y="8.4" width="11.2" height="11.2" rx="2.4"/><path d="M15.6 8.4V6.8a2.4 2.4 0 0 0-2.4-2.4H6.8a2.4 2.4 0 0 0-2.4 2.4v6.4a2.4 2.4 0 0 0 2.4 2.4h1.6"/>`,
    paste: `<rect x="5" y="5.4" width="14" height="15" rx="2.4"/><path d="M9 5.4V4.6A1.6 1.6 0 0 1 10.6 3h2.8A1.6 1.6 0 0 1 15 4.6v.8M8.6 11.4h6.8M8.6 15h4.6"/>`,
    duplicate: `<rect x="4" y="4" width="12" height="12" rx="2.6"/><path d="M8 20h9.4a2.6 2.6 0 0 0 2.6-2.6V8"/><path d="M10 7.2v5.6M7.2 10h5.6"/>`,
    selectAll: `<rect x="4" y="4" width="16" height="16" rx="3" stroke-dasharray="3.2 2.6"/><path d="m8.4 12.2 2.6 2.6 4.8-5.2"/>`,
    download: `<path d="M12 3.8v11.4M7.6 10.8 12 15.2l4.4-4.4M4.6 19.8h14.8"/>`,
    folder: `<path d="M3.6 7.2a2 2 0 0 1 2-2h4l2 2.2h6.8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5.6a2 2 0 0 1-2-2z"/>`,
    refresh: `<path d="M19.4 12a7.4 7.4 0 1 1-2.2-5.2"/><path d="M19.6 4.4v4.4H15.2"/>`,
    plus: `<path d="M12 5.4v13.2M5.4 12h13.2"/>`,
    minus: `<path d="M5.4 12h13.2"/>`,
    x: `<path d="m6.4 6.4 11.2 11.2M17.6 6.4 6.4 17.6"/>`,
    check: `<path d="m5.2 12.4 4.8 4.8 8.8-10"/>`,
    external: `<path d="M13.4 5H19v5.6M19 5l-8 8"/><path d="M18.8 13.6v4.6a1.8 1.8 0 0 1-1.8 1.8H5.8A1.8 1.8 0 0 1 4 18.2V7a1.8 1.8 0 0 1 1.8-1.8h4.6"/>`,
    warning: `<path d="M12 4.2 21 19.6H3z"/><path d="M12 9.6v4.6"/><circle cx="12" cy="16.8" r=".9" fill="currentColor" stroke="none"/>`,
    info: `<circle cx="12" cy="12" r="8.6"/><path d="M12 11v5.4"/><circle cx="12" cy="8" r="1" fill="currentColor" stroke="none"/>`,
    monitor: `<rect x="3.4" y="4.6" width="17.2" height="11.6" rx="2.4"/><path d="M8.6 20h6.8M12 16.2V20"/>`,
    panel: `<rect x="4" y="5" width="16" height="14" rx="2.8"/><path d="M4 9.4h16"/><circle cx="7.2" cy="7.2" r=".9" fill="currentColor" stroke="none"/><circle cx="10" cy="7.2" r=".9" fill="currentColor" stroke="none"/>`,
    windowApp: `<rect x="3.4" y="4.6" width="17.2" height="14.8" rx="2.4"/><path d="M3.4 8.8h17.2"/><circle cx="6.6" cy="6.7" r=".8" fill="currentColor" stroke="none"/><circle cx="9.2" cy="6.7" r=".8" fill="currentColor" stroke="none"/><path d="M8 12.4h8M8 15.6h5"/>`,
    target: `<circle cx="12" cy="12" r="7.6"/><circle cx="12" cy="12" r="2.6"/><path d="M12 2.6v3M12 18.4v3M2.6 12h3M18.4 12h3"/>`,
    cursor: `<path d="M5.4 3.4v15.4l4.1-3.9 2.9 5.6 2.5-1.3-2.9-5.4 5.2-.3z" fill="currentColor" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>`,
    touchpad: `<rect x="4.6" y="3.4" width="14.8" height="17.2" rx="3.2"/><path d="M4.6 15.4h14.8M12 15.4v5.2"/>`,
    keyboard: `<rect x="2.6" y="6" width="18.8" height="12" rx="2.6"/><path d="M6.4 9.4h.2M9.4 9.4h.2M12.4 9.4h.2M15.4 9.4h.2M18 9.4h.2M7 12.4h.2M10 12.4h.2M13 12.4h.2M16 12.4h.2M8.4 15.4h7.2" stroke-width="2"/>`,
    palette: `<path d="M12 3.6a8.4 8.4 0 0 0 0 16.8c1.5 0 2.2-.9 2.2-1.9 0-1.5-1-1.8-1-2.9 0-.9.8-1.6 1.9-1.6h1.6a3.6 3.6 0 0 0 3.7-3.8C20.4 6.9 16.8 3.6 12 3.6z"/><circle cx="8" cy="10" r="1.1" fill="currentColor" stroke="none"/><circle cx="11.6" cy="7.4" r="1.1" fill="currentColor" stroke="none"/><circle cx="15.8" cy="9" r="1.1" fill="currentColor" stroke="none"/>`,
    gauge: `<path d="M4.2 16.8a8.2 8.2 0 1 1 15.6 0"/><path d="m12 14 4-4.6"/><circle cx="12" cy="14.4" r="1.6" fill="currentColor" stroke="none"/><path d="M5.6 20h12.8"/>`,
    share: `<path d="M12 15.4V4.2M8.2 7.4 12 3.6l3.8 3.8"/><path d="M6 11.4H5.4a1.8 1.8 0 0 0-1.8 1.8v5.4a1.8 1.8 0 0 0 1.8 1.8h13.2a1.8 1.8 0 0 0 1.8-1.8v-5.4a1.8 1.8 0 0 0-1.8-1.8H18"/>`,
    wrench: `<path d="M14.6 6.8a4.2 4.2 0 0 0-5.4 5.2L4.4 16.8a2 2 0 0 0 2.8 2.8l4.8-4.8a4.2 4.2 0 0 0 5.2-5.4l-2.6 2.6-2.4-.6-.6-2.4z"/>`,
    record: `<circle cx="12" cy="12" r="5.6" fill="currentColor" stroke="none"/>`,
    search: `<circle cx="10.8" cy="10.8" r="6.2"/><path d="m15.6 15.6 4.6 4.6"/>`,
    lock: `<rect x="5" y="10.4" width="14" height="10" rx="2.6"/><path d="M8.2 10.4V7.8a3.8 3.8 0 0 1 7.6 0v2.6"/><circle cx="12" cy="15.4" r="1.3" fill="currentColor" stroke="none"/>`,
    mouse: `<rect x="7" y="3" width="10" height="18" rx="5"/><path d="M12 7v4"/>`,
    hand: `<path d="M8.2 12.4V6.6a1.6 1.6 0 0 1 3.2 0v4.6V5.4a1.6 1.6 0 0 1 3.2 0v5.8-3.4a1.6 1.6 0 0 1 3.2 0v6.6c0 3.6-2.4 6-5.8 6-2.4 0-4.2-1.2-5.4-3.4l-3-4.8a1.5 1.5 0 0 1 2.4-1.8l1.4 1.4z"/>`,
  };
  // Mouse-mode aliases reuse the same visual language as their tools.
  I.mouseDraw = I.pen;
  I.mouseSelective = I.target;
  I.mouseClick = I.cursor;
  I.mouseInteractive = I.hand;
  I.mouseLock = I.lock;

  window.LUMA_ICONS = I;
  window.ic = function (name, size = 18, cls = "") {
    const body = I[name] || I.info;
    return `<svg class="ic ${cls}" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${body}</svg>`;
  };
})();
