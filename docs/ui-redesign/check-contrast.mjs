#!/usr/bin/env node
// Verifies the Material 3 Expressive colour roles in `qml/Theme.qml`.
//
//   node docs/ui-redesign/check-contrast.mjs
//
// No dependencies. Every hex value below mirrors the resolved light/dark token
// in Theme.qml; what this script adds is the measured WCAG ratio for every pair
// the token layer makes a claim about, plus the derived selection container
// (`secondaryContainer` / `onSecondaryContainer`) that Theme builds from the
// seed with HSL. Change a token and this prints whether it still passes.

// ── OKLCH → sRGB (for regenerating the ramp from L/C/h) ────────────────────
function oklchToRgb(L, C, hDeg) {
  const h = (hDeg * Math.PI) / 180;
  const a = C * Math.cos(h);
  const b = C * Math.sin(h);
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const lin = [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
  const enc = (v) => (v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055);
  return lin.map((v) => Math.min(1, Math.max(0, enc(v))));
}

const hex = (L, C, h) =>
  "#" +
  oklchToRgb(L, C, h)
    .map((v) => Math.round(v * 255).toString(16).padStart(2, "0"))
    .join("");

const parse = (value) => [1, 3, 5].map((i) => parseInt(value.slice(i, i + 2), 16) / 255);

function luminance(rgb) {
  const lin = rgb.map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
}

const ratio = (fg, bg) => {
  const a = luminance(parse(fg));
  const b = luminance(parse(bg));
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
};

const mix = (fg, bg, alpha) =>
  "#" +
  parse(fg)
    .map((v, i) => Math.round((v * alpha + parse(bg)[i] * (1 - alpha)) * 255).toString(16).padStart(2, "0"))
    .join("");

// ── HSL helpers, mirroring Theme.qml ──────────────────────────────────────
function rgbToHsl(value) {
  const [r, g, b] = parse(value);
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const l = (max + min) / 2;
  const delta = max - min;
  let h = 0;
  let s = 0;
  if (delta > 0.00001) {
    s = l > 0.5 ? delta / (2 - max - min) : delta / (max + min);
    if (max === r) h = ((g - b) / delta + (g < b ? 6 : 0)) * 60;
    else if (max === g) h = ((b - r) / delta + 2) * 60;
    else h = ((r - g) / delta + 4) * 60;
  }
  return { h, s, l };
}

function hslToHex(hue, saturation, lightness) {
  const h = (((hue % 360) + 360) % 360) / 360;
  const s = Math.max(0, Math.min(1, saturation));
  const l = Math.max(0, Math.min(1, lightness));
  const q = l < 0.5 ? l * (1 + s) : l + s - l * s;
  const p = 2 * l - q;
  const channel = (t) => {
    let v = t;
    if (v < 0) v += 1;
    if (v > 1) v -= 1;
    if (v < 1 / 6) return p + (q - p) * 6 * v;
    if (v < 1 / 2) return q;
    if (v < 2 / 3) return p + (q - p) * (2 / 3 - v) * 6;
    return p;
  };
  return (
    "#" +
    [channel(h + 1 / 3), channel(h), channel(h - 1 / 3)]
      .map((v) => Math.round(v * 255).toString(16).padStart(2, "0"))
      .join("")
  );
}

const withLightness = (value, lightness) => {
  const hsl = rgbToHsl(value);
  return hslToHex(hsl.h, hsl.s, lightness);
};

const secondaryContainer = (accent, isDark) =>
  hslToHex(rgbToHsl(accent).h, isDark ? 0.36 : 0.72, isDark ? 0.25 : 0.90);
const onSecondaryContainer = (accent, isDark) =>
  hslToHex(rgbToHsl(accent).h, 0.55, isDark ? 0.93 : 0.13);
const tertiaryContainer = (accent, isDark) =>
  hslToHex(rgbToHsl(accent).h + 60, isDark ? 0.38 : 0.52, isDark ? 0.27 : 0.90);
const onTertiaryContainer = (accent, isDark) =>
  hslToHex(rgbToHsl(accent).h + 60, isDark ? 0.65 : 0.60, isDark ? 0.90 : 0.14);

function readableInk(background, preferred) {
  const candidate = preferred;
  if (ratio(background, candidate) >= 4.5) return candidate;
  return luminance(parse(background)) > 0.45 ? "#101413" : "#ffffff";
}

// ── The tokens (qml/Theme.qml) ────────────────────────────────────────────
const light = {
  window: "#e6ebf4",
  chrome: "#f3f6fc",
  canvas: "#ffffff",
  toolbar: "#ffffff",
  raised: "#ffffff",
  field: "#edf2fa",
  inset: "#f3f6fc",
  hairline: "#e1e3e1",
  line: "#747775",
  lineStrong: "#444746",
  ink: "#1f1f1f",
  inkSecondary: "#444746",
  inkTertiary: "#5f6368",
  accent: "#0b57d0",
  danger: "#ba2b2e",
  warning: "#8d5a00",
  success: "#227849",
  inverseSurface: "#303134",
  inverseOnSurface: "#f8f9fa",
  inverseError: "#f47b74",
  inverseSuccess: "#7bc495",
};

const dark = {
  window: "#171717",
  chrome: "#242424",
  canvas: "#1f2020",
  toolbar: "#2c2c2c",
  raised: "#303030",
  field: "#212122",
  inset: "#242424",
  hairline: "#3a3a3a",
  line: "#8e8e8e",
  lineStrong: "#c7c7c7",
  ink: "#e3e3e3",
  inkSecondary: "#c7c7c7",
  inkTertiary: "#ababab",
  accent: "#a8c7fa",
  danger: "#f47b74",
  warning: "#e6b55d",
  success: "#7bc495",
  inverseSurface: "#e3e3e3",
  inverseOnSurface: "#1f2020",
  inverseError: "#ba2b2e",
  inverseSuccess: "#227849",
};

// Literal file-family tables mirrored verbatim from `qml/Theme.qml`.
const fileFamiliesLight = {
  folder: "#7c5d2f",
  document: "#57608e",
  spreadsheet: "#476f48",
  presentation: "#89524d",
  pdf: "#87515d",
  image: "#79547b",
  video: "#6a5988",
  audio: "#815a33",
  archive: "#87553e",
  code: "#336a88",
  text: "#3f678c",
  font: "#645b8b",
  executable: "#6a6630",
  other: "#4d638e",
};
const fileFamiliesDark = {
  folder: "#d2b690",
  document: "#afb8e2",
  spreadsheet: "#a3c5a3",
  presentation: "#dfaca7",
  pdf: "#ddabb5",
  image: "#cfaed0",
  video: "#c0b2dc",
  audio: "#d6b393",
  archive: "#dcaf9b",
  code: "#95c1dc",
  text: "#9dbfe0",
  font: "#bbb4df",
  executable: "#c0bd91",
  other: "#a7bbe2",
};

// The fixed tag options (§6.1.7). Stored as the light spelling; the dark list
// is the paint-side variant. They are marks, so the bar is the 3:1 non-text
// threshold.
const tagPaletteLight = ["#a3392f", "#9a5a20", "#7d6a12", "#2f6b34", "#1d6560", "#2b5590", "#5b3f92", "#5c6169"];
const tagPaletteDark = ["#e08585", "#e0a377", "#ddc274", "#8fc48c", "#7fc3bd", "#82a9dd", "#ab93dd", "#a8adb4"];

// The destructive fill matches `Theme.error` / `Theme.errorSolidInk`.
const dangerSolidLight = "#ba2b2e";
const dangerSolidInkLight = "#ffffff";
const dangerSolidDark = "#f47b74";
const dangerSolidInkDark = "#3a0b0a";

// ── Report ─────────────────────────────────────────────────────────────────
const pad = (s, w) => String(s).padEnd(w);
let failures = 0;

function check(label, fg, bg, minimum) {
  const r = ratio(fg, bg);
  const ok = r >= minimum;
  if (!ok) failures += 1;
  console.log(`  ${ok ? "PASS" : "FAIL"}  ${pad(label, 34)} ${r.toFixed(2).padStart(6)}:1  (min ${minimum})`);
  return r;
}

for (const [name, t] of [["LIGHT", light], ["DARK", dark]]) {
  console.log(`\n${name} — text on surfaces`);
  for (const ink of ["ink", "inkSecondary", "inkTertiary"]) {
    for (const surface of ["canvas", "chrome", "toolbar", "raised", "field"]) {
      check(`${ink} / ${surface}`, t[ink], t[surface], ink === "ink" ? 7 : 4.5);
    }
  }

  console.log(`\n${name} — accent`);
  check("accent / canvas (non-text ≥3)", t.accent, t.canvas, 3);
  const container = secondaryContainer(t.accent, name === "DARK");
  const containerInk = readableInk(container, onSecondaryContainer(t.accent, name === "DARK"));
  console.log(`  ${pad("selection container", 34)} ${container}  ink ${containerInk}`);
  check("selectionInk / selection ≥ 4.5", containerInk, container, 4.5);
  check("inkTertiary / selection ≥ 4.5", t.inkTertiary, container, 4.5);
  const tContainer = tertiaryContainer(t.accent, name === "DARK");
  const tContainerInk = readableInk(tContainer, onTertiaryContainer(t.accent, name === "DARK"));
  console.log(`  ${pad("tertiary container", 34)} ${tContainer}  ink ${tContainerInk}`);
  check("inkOnTertiaryContainer / tertiaryContainer ≥ 4.5", tContainerInk, tContainer, 4.5);

  console.log(`\n${name} — semantic text`);
  for (const role of ["danger", "warning", "success"]) {
    check(`${role} / canvas`, t[role], t.canvas, 4.5);
    check(`${role} / toolbar`, t[role], t.toolbar, 4.5);
  }

  // The shared chip and text field (m3-2026.md §A1, §A2). The chip's selected
  // pair is the selection container measured above; what is new here is the
  // field's own well (`surfaceContainer`, the `field` token) carrying the
  // error line, the focus ring and the danger tone's container.
  console.log(`\n${name} — M3 2026 chips and text fields`);
  check("error / field", t.danger, t.field, 4.5);
  check("accent / field (non-text ≥3)", t.accent, t.field, 3);
  const errorContainer = name === "LIGHT" ? "#ffdad6" : "#8c1d18";
  const errorContainerInk = readableInk(
    errorContainer,
    name === "LIGHT" ? "#410e0b" : "#ffdad6",
  );
  console.log(`  ${pad("error container", 34)} ${errorContainer}  ink ${errorContainerInk}`);
  check("errorContainerInk / errorContainer ≥ 4.5", errorContainerInk, errorContainer, 4.5);

  console.log(`\n${name} — tag marks (non-text ≥3)`);
  const tags = name === "LIGHT" ? tagPaletteLight : tagPaletteDark;
  tags.forEach((colour, index) => check(`tag ${index + 1} / canvas`, colour, t.canvas, 3));

  console.log(`\n${name} — destructive fill`);
  check("inkOnError on dangerSolid",
          name === "LIGHT" ? dangerSolidInkLight : dangerSolidInkDark,
          name === "LIGHT" ? dangerSolidLight : dangerSolidDark, 4.5);

  console.log(`\n${name} — inverse surfaces (Toast / ToolTip)`);
  const inversePrimary = withLightness(t.accent, name === "DARK" ? 0.34 : 0.76);
  check("inverseOnSurface / inverseSurface", t.inverseOnSurface, t.inverseSurface, 4.5);
  check("inversePrimary / inverseSurface", inversePrimary, t.inverseSurface, 4.5);
  check("inverseError / inverseSurface (non-text ≥3)", t.inverseError, t.inverseSurface, 3);
  check("inverseSuccess / inverseSurface (non-text ≥3)", t.inverseSuccess, t.inverseSurface, 3);
}

console.log("\nFILE CATEGORIES — literal Theme.qml contrast on canvas");
for (const name of Object.keys(fileFamiliesLight)) {
  const l = fileFamiliesLight[name];
  const d = fileFamiliesDark[name];
  check(`${name} (light) / canvas`, l, light.canvas, 4.5);
  check(`${name} (dark) / canvas`, d, dark.canvas, 4.5);
}

console.log(
  failures === 0
    ? "\nAll checks pass."
    : `\n${failures} check(s) failed.`
);
process.exitCode = failures === 0 ? 0 : 1;
