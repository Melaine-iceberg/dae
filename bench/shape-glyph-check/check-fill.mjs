// Checks the four fill-rule captures written by `qml/fill-probe.qml`.
//
// Synthetic areas are known in closed form. The four Material marks are
// compared against the product's `renderMaterialMark` reference in
// `out/raster-fill` (generate it with the same DPR as the capture).
//
// Usage: bun check-fill.mjs <out-dir> <raster-dir>

import { readFileSync, existsSync } from "node:fs"
import { join } from "node:path"

const outDir = process.argv[2] ?? "out"
const rasterDir = process.argv[3] ?? "out/raster-fill"
const LOGICAL_WIDTH = 1040
const LOGICAL_HEIGHT = 540
const CASES = ["curve-winding", "curve-oddeven", "geometry-winding", "geometry-oddeven"]
const MATERIAL = [
  { mark: "gear", x: 40, y: 300 },
  { mark: "info", x: 280, y: 300 },
  { mark: "file", x: 520, y: 300 },
  { mark: "search", x: 760, y: 300 }
]
const AREA_TOLERANCE = 0.035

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

function readRawRgb(path) {
  const data = readFileSync(path)
  const width = data.readUInt32LE(0)
  const height = data.readUInt32LE(4)
  if (data.length !== 8 + width * height * 3)
    throw new Error(`${path}: bad raw RGB length`)
  return {
    width,
    height,
    rgb(x, y) {
      const at = 8 + (y * width + x) * 3
      return [data[at], data[at + 1], data[at + 2]]
    }
  }
}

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
  if (r < 80 && g < 80 && b < 80)
    return "dark"
  return "other"
}

function inkCoverage([r, g, b]) {
  // Ink is #202020 over white; coverage is 1 - (pixel-32)/(255-32).
  const gray = 0.299 * r + 0.587 * g + 0.114 * b
  return Math.max(0, Math.min(1, (255 - gray) / (255 - 32)))
}

function checkSynthetic(name, bitmap, dpr) {
  const scale2 = dpr * dpr
  const counts = { blue: 0, red: 0, green: 0, orange: 0 }
  for (let y = 0; y < bitmap.height; y += 1) {
    for (let x = 0; x < bitmap.width; x += 1) {
      const kind = classify(bitmap.rgb(x, y))
      if (kind in counts)
        counts[kind] += 1
    }
  }
  const winding = name.endsWith("winding")
  const expected = {
    blue: 33600 * scale2,
    red: (winding ? 40000 : 33600) * scale2,
    green: (winding ? 45200 : 39200) * scale2,
    orange: (winding ? 25600 : 0) * scale2
  }
  const failures = []
  for (const [color, want] of Object.entries(expected)) {
    const got = counts[color]
    const tolerance = Math.max(3, AREA_TOLERANCE * Math.max(1, want))
    if (Math.abs(got - want) > tolerance)
      failures.push(`${color} ${got} vs ${want.toFixed(0)}`)
  }
  return { counts, failures }
}

function checkMaterial(name, bitmap, dpr) {
  const failures = []
  const details = []
  for (const { mark, x, y } of MATERIAL) {
    const refPath = join(rasterDir, `${mark}-dp200-w${Math.round(200 * dpr)}.rgb`)
    if (!existsSync(refPath)) {
      failures.push(`${mark}: missing reference ${refPath}`)
      continue
    }
    const ref = readRawRgb(refPath)
    const originX = Math.round(x * dpr)
    const originY = Math.round(y * dpr)
    const edge = Math.round(200 * dpr)
    if (originX + edge > bitmap.width || originY + edge > bitmap.height) {
      failures.push(`${mark}: capture region outside bitmap`)
      continue
    }
    let refInk = 0
    let capInk = 0
    let inter = 0
    let sumRef = 0
    let sumCap = 0
    let absDiff = 0
    for (let py = 0; py < edge; py += 1) {
      for (let px = 0; px < edge; px += 1) {
        const refCov = inkCoverage(ref.rgb(px, py))
        const capCov = inkCoverage(bitmap.rgb(originX + px, originY + py))
        const refInkOn = refCov > 0.05
        const capInkOn = capCov > 0.05
        if (refInkOn) refInk += 1
        if (capInkOn) capInk += 1
        if (refInkOn && capInkOn) inter += 1
        sumRef += refCov
        sumCap += capCov
        absDiff += Math.abs(refCov - capCov)
      }
    }
    const union = refInk + capInk - inter
    const iou = union > 0 ? inter / union : 1
    const coverageRatio = sumRef > 0 ? sumCap / sumRef : 1
    details.push({ mark, iou, coverageRatio, refInk, capInk })
    if (iou < 0.94)
      failures.push(`${mark}: IoU ${iou.toFixed(3)} < 0.94`)
    if (Math.abs(coverageRatio - 1) > 0.03)
      failures.push(`${mark}: coverage ${coverageRatio.toFixed(3)} vs 1.000`)
  }
  return { failures, details }
}

let failed = 0
for (const name of CASES) {
  const path = join(outDir, `fill-${name}.bmp`)
  if (!existsSync(path)) {
    console.log(`${name}: FAIL - missing ${path}`)
    failed += 1
    continue
  }
  try {
    const bitmap = decodeBmp(path)
    const dpr = bitmap.width / LOGICAL_WIDTH
    if (Math.abs(bitmap.height - LOGICAL_HEIGHT * dpr) > 1)
      throw new Error(`unexpected capture size ${bitmap.width}x${bitmap.height}`)
    const synthetic = checkSynthetic(name, bitmap, dpr)
    const material = checkMaterial(name, bitmap, dpr)
    const failures = [...synthetic.failures, ...material.failures]
    const materialSummary = material.details
      .map((d) => `${d.mark} IoU ${d.iou.toFixed(3)} cov ${d.coverageRatio.toFixed(3)}`)
      .join(", ")
    if (failures.length > 0) {
      console.log(`${name}: FAIL - ${failures.join("; ")} | ${materialSummary}`)
      failed += 1
    } else {
      console.log(
        `${name}: PASS - ${bitmap.width}x${bitmap.height} (DPR ${dpr}) | ` +
        `blue=${synthetic.counts.blue} red=${synthetic.counts.red} ` +
        `green=${synthetic.counts.green} orange=${synthetic.counts.orange} | ${materialSummary}`
      )
    }
  } catch (error) {
    console.log(`${name}: FAIL - ${error.message}`)
    failed += 1
  }
}
process.exit(failed === 0 ? 0 : 1)
