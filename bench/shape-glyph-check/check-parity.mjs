// Compares the two all-marks Shape captures against the product's
// `renderMaterialMark` references for the same mark, dp and device-pixel edge.
//
// Usage: bun check-parity.mjs <out-dir> <raster-dir>

import { readFileSync, existsSync } from "node:fs"
import { join } from "node:path"

const outDir = process.argv[2] ?? "out/parity-150"
const rasterDir = process.argv[3] ?? "out/raster"
const marksJson = JSON.parse(
  readFileSync(new URL("../../qml/material-marks.json", import.meta.url), "utf8"))
const MARKS = Object.keys(marksJson).filter((key) => !key.startsWith("_")).sort()
const SIZES = [8, 12, 16, 28]
const CELL_LOGICAL = 56
const COLUMNS = 16
const TOTAL_CELLS = MARKS.length * SIZES.length
const ROWS = Math.ceil(TOTAL_CELLS / COLUMNS)
const LOGICAL_WIDTH = COLUMNS * CELL_LOGICAL
const LOGICAL_HEIGHT = ROWS * CELL_LOGICAL
const CASES = ["curve", "geometry"]
const COVERAGE_ON = 0.05
const DIFF_ON = 0.15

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

function coverage([r, g, b]) {
  const gray = 0.299 * r + 0.587 * g + 0.114 * b
  return Math.max(0, Math.min(1, (255 - gray) / 223))
}

function compareRegion(bitmap, ref, originX, originY) {
  const edge = ref.width
  let refSum = 0
  let capSum = 0
  let refPixels = 0
  let capPixels = 0
  let inter = 0
  let absSum = 0
  let maxDelta = 0
  let bigDiff = 0
  const refBox = { left: edge, top: edge, right: -1, bottom: -1 }
  const capBox = { left: edge, top: edge, right: -1, bottom: -1 }
  for (let y = 0; y < edge; y += 1) {
    for (let x = 0; x < edge; x += 1) {
      const r = coverage(ref.rgb(x, y))
      const c = coverage(bitmap.rgb(originX + x, originY + y))
      const rOn = r > COVERAGE_ON
      const cOn = c > COVERAGE_ON
      if (rOn) {
        refPixels += 1
        refBox.left = Math.min(refBox.left, x)
        refBox.top = Math.min(refBox.top, y)
        refBox.right = Math.max(refBox.right, x)
        refBox.bottom = Math.max(refBox.bottom, y)
      }
      if (cOn) {
        capPixels += 1
        capBox.left = Math.min(capBox.left, x)
        capBox.top = Math.min(capBox.top, y)
        capBox.right = Math.max(capBox.right, x)
        capBox.bottom = Math.max(capBox.bottom, y)
      }
      if (rOn && cOn) inter += 1
      refSum += r
      capSum += c
      const delta = Math.abs(r - c)
      absSum += delta
      maxDelta = Math.max(maxDelta, delta)
      if (delta > DIFF_ON)
        bigDiff += 1
    }
  }
  const union = refPixels + capPixels - inter
  const bboxDiff = ["left", "top", "right", "bottom"].reduce(
    (sum, key) => sum + (refBox[key] < 0 || capBox[key] < 0
      ? edge
      : Math.abs(refBox[key] - capBox[key])), 0)
  return {
    edge,
    iou: union > 0 ? inter / union : 1,
    coverageRatio: refSum > 0 ? capSum / refSum : 1,
    meanAbs: absSum / (edge * edge),
    maxDelta,
    bigDiff,
    bigDiffFraction: bigDiff / (edge * edge),
    refPixels,
    capPixels,
    bboxDiff
  }
}

function average(values) {
  return values.length > 0 ? values.reduce((sum, value) => sum + value, 0) / values.length : 0
}

let failed = 0
for (const name of CASES) {
  const path = join(outDir, `parity-${name}.bmp`)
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
    const cellDevice = Math.round(CELL_LOGICAL * dpr)
    const failures = []
    const rows = []
    for (let index = 0; index < MARKS.length; index += 1) {
      const mark = MARKS[index]
      for (let sizeIndex = 0; sizeIndex < SIZES.length; sizeIndex += 1) {
        const dp = SIZES[sizeIndex]
        const edge = Math.max(8, Math.round(dp * dpr))
        const refPath = join(rasterDir, `${mark}-dp${dp}-w${edge}.rgb`)
        if (!existsSync(refPath)) {
          failures.push(`${mark} dp${dp}: missing ${refPath}`)
          continue
        }
        const ref = readRawRgb(refPath)
        if (ref.width !== edge || ref.height !== edge) {
          failures.push(`${mark} dp${dp}: reference size ${ref.width} != ${edge}`)
          continue
        }
        const cellIndex = index * SIZES.length + sizeIndex
        const column = cellIndex % COLUMNS
        const row = Math.floor(cellIndex / COLUMNS)
        const originX = column * cellDevice + Math.floor((cellDevice - edge) / 2)
        const originY = row * cellDevice + Math.floor((cellDevice - edge) / 2)
        if (originX + edge > bitmap.width || originY + edge > bitmap.height) {
          failures.push(`${mark} dp${dp}: outside capture`)
          continue
        }
        const stats = compareRegion(bitmap, ref, originX, originY)
        rows.push({ mark, dp, ...stats })
      }
    }

    const bySize = SIZES.map((dp) => {
      const group = rows.filter((row) => row.dp === dp)
      return {
        dp,
        iou: average(group.map((row) => row.iou)),
        coverage: average(group.map((row) => row.coverageRatio)),
        bbox: average(group.map((row) => row.bboxDiff)),
        low: group.filter((row) => row.iou < 0.9).length,
        n: group.length
      }
    })
    const worst = [...rows].sort((a, b) => a.iou - b.iou).slice(0, 8)
    const fmt = (r) =>
      `${r.mark}@${r.dp}: IoU ${r.iou.toFixed(3)} cov ${r.coverageRatio.toFixed(3)} ` +
      `bbox ${r.bboxDiff} >15% ${(r.bigDiffFraction * 100).toFixed(1)}%`
    const overallIou = average(rows.map((row) => row.iou))
    const overallCoverage = average(rows.map((row) => row.coverageRatio))
    const lowIou = rows.filter((row) => row.iou < 0.8)
    const coverageOff = rows.filter((row) => Math.abs(row.coverageRatio - 1) > 0.1)
    if (failures.length > 0) {
      console.log(`${name}: missing inputs - ${failures.slice(0, 5).join("; ")}`)
      failed += 1
      continue
    }
    if (overallIou < 0.9 || Math.abs(overallCoverage - 1) > 0.05) {
      failed += 1
    }
    console.log(
      `${name}: ${overallIou >= 0.9 && Math.abs(overallCoverage - 1) <= 0.05 ? "PASS" : "FAIL"} ` +
      `(${rows.length} cells) avg IoU ${overallIou.toFixed(3)} avg cov ${overallCoverage.toFixed(3)} | ` +
      `IoU<0.8: ${lowIou.length}, cov>10%: ${coverageOff.length}`)
    for (const group of bySize) {
      console.log(
        `  dp${String(group.dp).padStart(2)}: avg IoU ${group.iou.toFixed(3)} ` +
        `avg cov ${group.coverage.toFixed(3)} avg bbox ${group.bbox.toFixed(2)} ` +
        `IoU<0.9: ${group.low}/${group.n}`)
    }
    console.log(`  worst: ${worst.map(fmt).join(" | ")}`)
  } catch (error) {
    console.log(`${name}: FAIL - ${error.message}`)
    failed += 1
  }
}
process.exit(failed === 0 ? 0 : 1)
