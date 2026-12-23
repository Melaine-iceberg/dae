// Measures the captures written by `run.ps1`. Pure Node/zlib PNG decode, no
// npm dependencies. Each image is segmented into text lines by its ink rows;
// the metrics describe how hard the glyph edges are without judging taste:
//
//   coverage   sum of darkness / 255 over the image (ink weight)
//   solid      pixels with darkness >= 0.90
//   partial    pixels with 0.10 <= darkness < 0.90 (anti-aliased edge)
//   fringe     pixels where R/G/B differ by more than 8 (subpixel AA)
//   edge       mean gradient magnitude (0..1) at pixels whose gradient is
//              above 0.08 — a larger value means a steeper edge
//   sharp      edge / (partial + solid): gradient per inked pixel
//
// Run: bun analyze.mjs out

import { readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { inflateSync } from "node:zlib"

const directory = process.argv[2] ?? "out"

function decode(path) {
  const bytes = readFileSync(path)
  let offset = 8
  let width = 0
  let height = 0
  let bitDepth = 0
  let colorType = 0
  const idat = []
  while (offset + 8 <= bytes.length) {
    const length = bytes.readUInt32BE(offset)
    const type = bytes.toString("ascii", offset + 4, offset + 8)
    const data = bytes.subarray(offset + 8, offset + 8 + length)
    if (type === "IHDR") {
      width = data.readUInt32BE(0)
      height = data.readUInt32BE(4)
      bitDepth = data[8]
      colorType = data[9]
      if (bitDepth !== 8 || (colorType !== 6 && colorType !== 2))
        throw new Error(`${path}: unsupported PNG (depth ${bitDepth}, type ${colorType})`)
    } else if (type === "IDAT") {
      idat.push(data)
    } else if (type === "IEND") {
      break
    }
    offset += 12 + length
  }
  const channels = colorType === 6 ? 4 : 3
  const stride = width * channels
  const raw = inflateSync(Buffer.concat(idat))
  const pixels = Buffer.alloc(height * stride)
  for (let y = 0; y < height; y += 1) {
    const filter = raw[y * (stride + 1)]
    const line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1))
    const out = pixels.subarray(y * stride, (y + 1) * stride)
    for (let x = 0; x < stride; x += 1) {
      const left = x >= channels ? out[x - channels] : 0
      const up = y > 0 ? pixels[(y - 1) * stride + x] : 0
      const upLeft = y > 0 && x >= channels ? pixels[(y - 1) * stride + x - channels] : 0
      let value = line[x]
      switch (filter) {
        case 0: break
        case 1: value += left; break
        case 2: value += up; break
        case 3: value += (left + up) >> 1; break
        case 4: {
          const p = left + up - upLeft
          const pa = Math.abs(p - left)
          const pb = Math.abs(p - up)
          const pc = Math.abs(p - upLeft)
          value += pa <= pb && pa <= pc ? left : pb <= pc ? up : upLeft
          break
        }
        default: throw new Error(`${path}: unknown PNG filter ${filter}`)
      }
      out[x] = value & 0xff
    }
  }
  return { width, height, channels, pixels }
}

function darknessAt(image, x, y) {
  const at = (y * image.width + x) * image.channels
  const r = image.pixels[at]
  const g = image.pixels[at + 1]
  const b = image.pixels[at + 2]
  const luma = 0.2126 * r + 0.7152 * g + 0.0722 * b
  return { dark: (255 - luma) / 255, fringe: Math.max(r, g, b) - Math.min(r, g, b) }
}

function lineBands(image) {
  const rows = []
  for (let y = 0; y < image.height; y += 1) {
    let ink = 0
    for (let x = 0; x < image.width; x += 1)
      if (darknessAt(image, x, y).dark > 0.08) ink += 1
    rows.push(ink)
  }
  const bands = []
  let start = -1
  for (let y = 0; y <= image.height; y += 1) {
    const on = y < image.height && rows[y] > 0
    if (on && start < 0) start = y
    if (!on && start >= 0) {
      if (y - start >= 2) bands.push([start, y])
      start = -1
    }
  }
  return bands
}

function measure(image, y0, y1) {
  let coverage = 0
  let solid = 0
  let partial = 0
  let fringe = 0
  let edgeSum = 0
  let edgeCount = 0
  for (let y = y0; y < y1; y += 1) {
    for (let x = 0; x < image.width; x += 1) {
      const { dark, fringe: f } = darknessAt(image, x, y)
      coverage += dark
      // #1c1e23 on white reaches luminance darkness 0.881, so "solid" is
      // relative to that ceiling rather than to pure black.
      if (dark >= 0.78) solid += 1
      else if (dark >= 0.08) partial += 1
      if (dark > 0.05 && f > 12) fringe += 1
      if (x > 0 && x + 1 < image.width && y > 0 && y + 1 < image.height) {
        const gx = darknessAt(image, x + 1, y).dark - darknessAt(image, x - 1, y).dark
        const gy = darknessAt(image, x, y + 1).dark - darknessAt(image, x, y - 1).dark
        const grad = Math.hypot(gx, gy) / 2
        if (grad > 0.08) {
          edgeSum += grad
          edgeCount += 1
        }
      }
    }
  }
  return {
    coverage,
    solid,
    partial,
    fringe,
    edge: edgeCount > 0 ? edgeSum / edgeCount : 0,
    sharp: edgeCount > 0 ? edgeSum / edgeCount / ((partial + solid) / Math.max(1, y1 - y0)) : 0
  }
}

function summarize(path) {
  const image = decode(path)
  const bands = lineBands(image)
  const all = measure(image, 0, image.height)
  const lines = bands.map(([y0, y1]) => {
    const m = measure(image, y0, y1)
    return { y0, y1, ...m }
  })
  // The per-line edge mean is more useful than the image-level one, because a
  // blank area would otherwise dilute the edge count.
  const edge = lines.length > 0
    ? lines.reduce((sum, line) => sum + line.edge, 0) / lines.length : all.edge
  return { path, width: image.width, height: image.height, bands: bands.length, all, edge, lines }
}

const files = readdirSync(directory)
  .filter((name) => /^(qt|curve|native|native-raw)-\d+(_\d+)?\.png$/.test(name))
  .sort()

if (files.length === 0) {
  console.error(`no captures matching qt/curve/native*.png in ${directory}`)
  process.exit(1)
}

const rows = []
for (const name of files) {
  const summary = summarize(join(directory, name))
  const m = summary.all
  rows.push({
    capture: name,
    size: `${summary.width}x${summary.height}`,
    bands: summary.bands,
    inkPx: m.coverage.toFixed(0),
    solid: m.solid,
    partial: m.partial,
    aaRatio: (m.partial / Math.max(1, m.partial + m.solid)).toFixed(3),
    fringe: m.fringe,
    edge: summary.edge.toFixed(3)
  })
}

console.table(rows)

// Pair each QtRendering capture with the two NativeRendering variants at the
// same DPR so the direction is unambiguous even if a single number is noisy.
const byName = new Map(rows.map((row) => [row.capture, row]))
const base = (name) => name.replace(/^[a-z-]+-(?=\d)/, "")
for (const name of [...byName.keys()].filter((n) => n.startsWith("qt-"))) {
  const suffix = base(name)
  const qt = byName.get(name)
  for (const mode of ["curve", "native", "native-raw"]) {
    const other = [...byName.values()].find((row) => row.capture.endsWith(`-${suffix}`) && row.capture.startsWith(`${mode}-`))
    if (!other) continue
    const pct = (a, b) => `${(((a - b) / b) * 100).toFixed(1)}%`
    console.log(`${suffix}: ${mode} vs qt — edge ${other.edge} vs ${qt.edge} (${pct(+other.edge, +qt.edge)}), ` +
      `aaRatio ${other.aaRatio} vs ${qt.aaRatio}, fringe ${other.fringe} vs ${qt.fringe}`)
  }
}
