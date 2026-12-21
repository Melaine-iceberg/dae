// Compares Winding vs OddEven captures for every mark in both Shape renderers.
// Also compares each against the product raster at the same 64 dp / DPR.
//
// Usage: bun check-fill-scan.mjs <out-dir> <raster-dir>

import { readFileSync, existsSync } from "node:fs"
import { join } from "node:path"

const outDir = process.argv[2] ?? "out/fill-scan"
const rasterDir = process.argv[3] ?? "out/raster-fill-scan"
const marksJson = JSON.parse(
  readFileSync(new URL("../../qml/material-marks.json", import.meta.url), "utf8"))
const MARKS = Object.keys(marksJson).filter((key) => !key.startsWith("_")).sort()
const ICON_DP = 64
const CELL_LOGICAL = 72
const COLUMNS = 12
const ROWS = Math.ceil(MARKS.length / COLUMNS)
const LOGICAL_WIDTH = COLUMNS * CELL_LOGICAL
const LOGICAL_HEIGHT = ROWS * CELL_LOGICAL
const RENDERERS = ["curve", "geometry"]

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

function cellOrigin(index, dpr) {
  const cellDevice = Math.round(CELL_LOGICAL * dpr)
  const edge = Math.round(ICON_DP * dpr)
  const column = index % COLUMNS
  const row = Math.floor(index / COLUMNS)
  return {
    edge,
    x: column * cellDevice + Math.floor((cellDevice - edge) / 2),
    y: row * cellDevice + Math.floor((cellDevice - edge) / 2)
  }
}

function countDifference(a, b, origin, edge, dpr) {
  let differing = 0
  let maxDelta = 0
  let sumA = 0
  let sumB = 0
  for (let y = 0; y < edge; y += 1) {
    for (let x = 0; x < edge; x += 1) {
      const ca = coverage(a.rgb(origin.x + x, origin.y + y))
      const cb = coverage(b.rgb(origin.x + x, origin.y + y))
      sumA += ca
      sumB += cb
      const delta = Math.abs(ca - cb)
      if (delta > 0.02)
        differing += 1
      maxDelta = Math.max(maxDelta, delta)
    }
  }
  return { differing, maxDelta, coverageRatio: sumA > 0 ? sumB / sumA : 1, sumA, sumB }
}

function compareToRaster(bitmap, ref, origin, edge) {
  let inter = 0
  let refPixels = 0
  let capPixels = 0
  let refSum = 0
  let capSum = 0
  for (let y = 0; y < edge; y += 1) {
    for (let x = 0; x < edge; x += 1) {
      const r = coverage(ref.rgb(x, y))
      const c = coverage(bitmap.rgb(origin.x + x, origin.y + y))
      const rOn = r > 0.05
      const cOn = c > 0.05
      if (rOn) refPixels += 1
      if (cOn) capPixels += 1
      if (rOn && cOn) inter += 1
      refSum += r
      capSum += c
    }
  }
  const union = refPixels + capPixels - inter
  return {
    iou: union > 0 ? inter / union : 1,
    coverageRatio: refSum > 0 ? capSum / refSum : 1
  }
}

let failed = 0
for (const renderer of RENDERERS) {
  const windingPath = join(outDir, `fillscan-${renderer}-winding.bmp`)
  const oddEvenPath = join(outDir, `fillscan-${renderer}-oddeven.bmp`)
  if (!existsSync(windingPath) || !existsSync(oddEvenPath)) {
    console.log(`${renderer}: FAIL - missing captures`)
    failed += 1
    continue
  }
  const winding = decodeBmp(windingPath)
  const oddEven = decodeBmp(oddEvenPath)
  const dpr = winding.width / LOGICAL_WIDTH
  if (Math.abs(winding.height - LOGICAL_HEIGHT * dpr) > 1) {
    console.log(`${renderer}: FAIL - unexpected capture size`)
    failed += 1
    continue
  }
  const ruleDiff = []
  const lowIou = []
  let iouSum = 0
  let covSum = 0
  for (let index = 0; index < MARKS.length; index += 1) {
    const mark = MARKS[index]
    const origin = cellOrigin(index, dpr)
    const diff = countDifference(winding, oddEven, origin, origin.edge, dpr)
    if (diff.differing > 0 || diff.coverageRatio !== 1)
      ruleDiff.push(`${mark}: ${diff.differing}px max ${diff.maxDelta.toFixed(2)}`)
    const refPath = join(rasterDir, `${mark}-dp${ICON_DP}-w${origin.edge}.rgb`)
    if (existsSync(refPath)) {
      const stats = compareToRaster(winding, readRawRgb(refPath), origin, origin.edge)
      iouSum += stats.iou
      covSum += stats.coverageRatio
      if (stats.iou < 0.95)
        lowIou.push(`${mark}: IoU ${stats.iou.toFixed(3)} cov ${stats.coverageRatio.toFixed(3)}`)
    }
  }
  console.log(
    `${renderer}: ${ruleDiff.length === 0 ? "PASS" : "FAIL"} - ` +
    `Winding vs OddEven differing marks: ${ruleDiff.length}/${MARKS.length}` +
    (ruleDiff.length > 0 ? ` (${ruleDiff.slice(0, 8).join("; ")})` : ""))
  if (rasterDir && existsSync(join(rasterDir, `${MARKS[0]}-dp${ICON_DP}-w${Math.round(ICON_DP * dpr)}.rgb`))) {
    console.log(
      `  vs raster: avg IoU ${(iouSum / MARKS.length).toFixed(3)} avg cov ` +
      `${(covSum / MARKS.length).toFixed(3)}, IoU<0.95: ${lowIou.length}/${MARKS.length}` +
      (lowIou.length > 0 ? ` (${lowIou.slice(0, 5).join("; ")})` : ""))
  }
  if (ruleDiff.length > 0)
    failed += 1
}
process.exit(failed === 0 ? 0 : 1)
