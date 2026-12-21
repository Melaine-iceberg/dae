// Checks the two captures written by `probe.qml` without any npm dependency.
// The BMP is read by hand; expected areas and hit points derive from the QML
// fixture at the capture's actual DPR, so the same check works at 100%, 125%
// and 150%.
//
// What this proves is limited on purpose: `PathSvg` parses and paints `A/a`
// arcs. It does not prove self-intersection fill rules, stroke compensation
// or that a Shape per icon is cheaper than the current raster cache.

import { readFileSync } from "node:fs"
import { join } from "node:path"

const directory = process.argv[2] ?? "out"
const CASES = ["curve", "geometry"]
const AREA_TOLERANCE = 0.03

function decodeBmp(path) {
  const data = readFileSync(path)
  if (data.toString("ascii", 0, 2) !== "BM")
    throw new Error(`${path}: not a BMP`)
  const offset = data.readUInt32LE(10)
  const header = data.readUInt32LE(14)
  if (header < 40)
    throw new Error(`${path}: unsupported BMP header ${header}`)
  const width = data.readInt32LE(18)
  const rawHeight = data.readInt32LE(22)
  const bpp = data.readUInt16LE(28)
  const compression = data.readUInt32LE(30)
  if (bpp !== 24 && bpp !== 32)
    throw new Error(`${path}: unsupported ${bpp}-bit BMP`)
  if (compression !== 0)
    throw new Error(`${path}: compressed BMP (${compression})`)
  const height = Math.abs(rawHeight)
  const topDown = rawHeight < 0
  const bytes = bpp / 8
  const rowSize = Math.floor((bpp * width + 31) / 32) * 4
  if (width <= 0 || height <= 0 || offset + rowSize * height > data.length)
    throw new Error(`${path}: invalid BMP dimensions/data`)
  return {
    width,
    height,
    rgb(x, y) {
      const row = topDown ? y : height - 1 - y
      const at = offset + row * rowSize + x * bytes
      return [data[at + 2], data[at + 1], data[at]]
    }
  }
}

/// Loose solid-colour classes mirror the QML fill/stroke colours. Antialiased
/// edge pixels are intentionally "other" and are covered by area tolerance.
function classify([r, g, b]) {
  if (r > 245 && g > 245 && b > 245)
    return "white"
  if (b > 180 && r < 60 && g < 60)
    return "blue"
  if (r > 180 && g < 60 && b < 60)
    return "red"
  if (g > 90 && g < 200 && r < 60 && b < 60)
    return "green"
  if (r > 200 && g > 90 && g < 170 && b < 60)
    return "orange"
  if (r > 90 && r < 180 && b > 90 && b < 180 && g < 60)
    return "purple"
  if (r < 70 && g < 70 && b < 70)
    return "dark"
  return "other"
}

/// Logical start point of each fill's solid-colour bounding box.
const FILL_BOXES = {
  blue: [30, 30, 110, 110],
  red: [150, 30, 230, 110],
  green: [270, 30, 390, 110],
  orange: [420, 45, 520, 95],
  purple: [200, 220, 280, 280]
}

const SAMPLES = [
  [70, 70, "blue"],
  [35, 35, "white"],
  [190, 70, "red"],
  [155, 35, "white"],
  [330, 70, "green"],
  [272, 32, "white"],
  [280, 40, "green"],
  [470, 70, "orange"],
  [470, 50, "orange"],
  [470, 36, "white"],
  [240, 250, "purple"],
  [20, 20, "white"],
  [72, 232, "dark"],
  [104, 232, "dark"],
  [88, 216, "dark"],
  [88, 232, "white"],
  [88, 288, "dark"]
]

function checkCapture(name, path) {
  const bitmap = decodeBmp(path)
  const dpr = bitmap.width / 640
  if (dpr < 0.5 || Math.abs(bitmap.height - 360 * dpr) > 1)
    throw new Error(`${path}: ${bitmap.width}x${bitmap.height} is not a 640x360 dp capture`)
  const scale2 = dpr * dpr
  const expected = {
    blue: Math.PI * 40 * 40 * scale2,
    red: Math.PI * 40 * 40 * scale2,
    green: (120 * 80 - (4 - Math.PI) * 20 * 20) * scale2,
    orange: Math.PI * 50 * 25 * scale2,
    purple: 80 * 60 * scale2
  }
  const counts = { blue: 0, red: 0, green: 0, orange: 0, purple: 0, dark: 0 }
  const boxes = {}
  for (const color of Object.keys(FILL_BOXES))
    boxes[color] = { left: bitmap.width, top: bitmap.height, right: -1, bottom: -1 }

  for (let y = 0; y < bitmap.height; y += 1) {
    for (let x = 0; x < bitmap.width; x += 1) {
      const kind = classify(bitmap.rgb(x, y))
      if (kind === "other" || kind === "white")
        continue
      counts[kind] += 1
      const box = boxes[kind]
      if (box === undefined)
        continue
      box.left = Math.min(box.left, x)
      box.top = Math.min(box.top, y)
      box.right = Math.max(box.right, x)
      box.bottom = Math.max(box.bottom, y)
    }
  }

  const failures = []
  for (const [color, area] of Object.entries(expected)) {
    const drift = Math.abs(counts[color] - area) / area
    console.log(`${name} ${color}: ${counts[color]} px (expected ${area.toFixed(0)}, ${(drift * 100).toFixed(2)}% off)`)
    if (drift > AREA_TOLERANCE)
      failures.push(`${color} area ${counts[color]} vs ${area.toFixed(0)}`)
  }
  if (counts.dark < 500 * scale2)
    failures.push(`dark strokes missing (${counts.dark} px)`)

  const boxTolerance = Math.ceil(3 * dpr)
  for (const [color, [left, top, right, bottom]] of Object.entries(FILL_BOXES)) {
    const box = boxes[color]
    const want = [left * dpr, top * dpr, right * dpr, bottom * dpr]
    const got = [box.left, box.top, box.right, box.bottom]
    if (got.some((value, index) => Math.abs(value - want[index]) > boxTolerance))
      failures.push(`${color} bbox ${got.join(",")} vs ${want.map((v) => v.toFixed(1)).join(",")}`)
  }

  for (const [logicalX, logicalY, want] of SAMPLES) {
    const x = Math.min(bitmap.width - 1, Math.max(0, Math.floor(logicalX * dpr)))
    const y = Math.min(bitmap.height - 1, Math.max(0, Math.floor(logicalY * dpr)))
    const got = classify(bitmap.rgb(x, y))
    if (got !== want)
      failures.push(`sample (${logicalX},${logicalY}) expected ${want}, got ${got}`)
  }

  if (failures.length > 0) {
    console.log(`${name}: FAIL — ${failures.join("; ")}`)
    return false
  }
  console.log(`${name}: PASS — ${bitmap.width}x${bitmap.height} (DPR ${dpr}), areas within ${(AREA_TOLERANCE * 100).toFixed(0)}%, boxes and 17 samples match`)
  return true
}

let failed = 0
for (const name of CASES) {
  try {
    if (!checkCapture(name, join(directory, `${name}.bmp`)))
      failed += 1
  } catch (error) {
    console.log(`${name}: FAIL — ${error.message}`)
    failed += 1
  }
}
process.exit(failed === 0 ? 0 : 1)
