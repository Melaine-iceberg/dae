// Measures the effective device-pixel width of every line in the captures from
// `qml/stroke-probe.qml`. Coverage is integrated across the stroke so the
// measurement is independent of antialiasing phase.
//
// Usage: bun check-stroke.mjs <out-dir>

import { readFileSync, existsSync } from "node:fs"
import { join } from "node:path"

const outDir = process.argv[2] ?? "out"
const LOGICAL_WIDTH = 640
const LOGICAL_HEIGHT = 220
const ROWS = [
  { dp: 8, center: 30 },
  { dp: 12, center: 80 },
  { dp: 16, center: 130 },
  { dp: 28, center: 180 }
]
const PASSES = [
  { name: "curve-manual", renderer: "curve", strategy: "manual" },
  { name: "curve-cosmetic", renderer: "curve", strategy: "cosmetic" },
  { name: "curve-none", renderer: "curve", strategy: "none" },
  { name: "geometry-manual", renderer: "geometry", strategy: "manual" },
  { name: "geometry-cosmetic", renderer: "geometry", strategy: "cosmetic" },
  { name: "geometry-none", renderer: "geometry", strategy: "none" }
]
const TOLERANCE = 0.12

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

function median(values) {
  const sorted = [...values].sort((a, b) => a - b)
  const middle = Math.floor(sorted.length / 2)
  return sorted.length % 2 === 1
    ? sorted[middle]
    : (sorted[middle - 1] + sorted[middle]) / 2
}

function measureLine(bitmap, dpr, row) {
  const centerY = row.center * dpr
  const halfSpan = Math.ceil(12 * dpr)
  const xStart = Math.round(60 * dpr)
  const xEnd = Math.round(580 * dpr)
  const yStart = Math.max(0, Math.floor(centerY - halfSpan))
  const yEnd = Math.min(bitmap.height - 1, Math.ceil(centerY + halfSpan))
  const widths = []
  for (let x = xStart; x <= xEnd; x += 3) {
    let coverage = 0
    for (let y = yStart; y <= yEnd; y += 1) {
      const [r, g, b] = bitmap.rgb(x, y)
      coverage += (255 - (0.299 * r + 0.587 * g + 0.114 * b)) / 255
    }
    widths.push(coverage)
  }
  return median(widths)
}

let failed = 0
for (const pass of PASSES) {
  const path = join(outDir, `stroke-${pass.name}.bmp`)
  if (!existsSync(path)) {
    console.log(`${pass.name}: FAIL - missing ${path}`)
    failed += 1
    continue
  }
  try {
    const bitmap = decodeBmp(path)
    const dpr = bitmap.width / LOGICAL_WIDTH
    if (Math.abs(bitmap.height - LOGICAL_HEIGHT * dpr) > 1)
      throw new Error(`unexpected capture size ${bitmap.width}x${bitmap.height}`)
    const failures = []
    const parts = []
    for (const row of ROWS) {
      const boost = Math.max(1, row.dp / 16)
      const edge = Math.max(8, Math.round(row.dp * dpr))
      const currentRaster = 1.2 * boost * edge / row.dp
      const measured = measureLine(bitmap, dpr, row)
      parts.push(`dp${row.dp} ${measured.toFixed(3)}px (want ${currentRaster.toFixed(3)})`)
      if (pass.strategy === "none") {
        if (measured > currentRaster * 0.25)
          failures.push(`dp${row.dp}: uncompensated stroke ${measured.toFixed(3)} is not collapsed`)
        continue
      }
      if (Math.abs(measured - currentRaster) > TOLERANCE)
        failures.push(
          `dp${row.dp}: ${measured.toFixed(3)} vs ${currentRaster.toFixed(3)} device px`)
    }
    if (failures.length > 0) {
      console.log(`${pass.name}: FAIL - ${failures.join("; ")} | ${parts.join(", ")}`)
      failed += 1
    } else {
      console.log(`${pass.name}: PASS - DPR ${dpr} | ${parts.join(", ")}`)
    }
  } catch (error) {
    console.log(`${pass.name}: FAIL - ${error.message}`)
    failed += 1
  }
}
process.exit(failed === 0 ? 0 : 1)
