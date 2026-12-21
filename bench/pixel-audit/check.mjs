// Verifies the real-shell captures written by `audit.ps1`:
//
//   1. structural rules are one device pixel tall/wide at the expected DPR;
//   2. the Ctrl+A selection block has no blended seam across row boundaries;
//   3. selection margins sit on the 6 dp inset on the left.
//
// Runs with Bun or Node (zlib only, no npm dependencies).
//   bun bench/pixel-audit/check.mjs bench/pixel-audit/out

import { readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { inflateSync } from "node:zlib"

const directory = process.argv[2] ?? "out"
const WIDTH = 1540
const HEIGHT = 900
const HAIRLINE = [58, 58, 58]
const TOLERANCE = 1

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

function rgb(image, x, y) {
  const at = (y * image.width + x) * image.channels
  return [image.pixels[at], image.pixels[at + 1], image.pixels[at + 2]]
}

function same(a, b, tolerance = 0) {
  return Math.abs(a[0] - b[0]) <= tolerance
    && Math.abs(a[1] - b[1]) <= tolerance
    && Math.abs(a[2] - b[2]) <= tolerance
}

function key(a) {
  return `${a[0]},${a[1]},${a[2]}`
}

function modeColor(image, y, x0, x1) {
  const counts = new Map()
  let best = null
  let bestCount = 0
  for (let x = x0; x <= x1; x += 1) {
    const c = rgb(image, x, y)
    const k = key(c)
    const count = (counts.get(k) ?? 0) + 1
    counts.set(k, count)
    if (count > bestCount) {
      bestCount = count
      best = c
    }
  }
  return { color: best, fraction: bestCount / (x1 - x0 + 1) }
}

function checkRules(image, dpr) {
  const failures = []
  const sidebar = Math.floor(240 * dpr)
  const x0 = sidebar + Math.ceil(12 * dpr)
  const x1 = image.width - Math.ceil(12 * dpr)
  const hairlineRows = []
  for (let y = 0; y < 280; y += 1) {
    const { color, fraction } = modeColor(image, y, x0, x1)
    if (fraction > 0.9 && same(color, HAIRLINE)) hairlineRows.push(y)
  }
  const rules = []
  for (const y of hairlineRows) {
    if (rules.length > 0 && rules.at(-1).at(-1) === y - 1) rules.at(-1).push(y)
    else rules.push([y])
  }
  if (rules.length !== 2)
    failures.push(`expected 2 horizontal shell rules above the list, found ${rules.length}: ${rules.map((r) => r.join("-")).join(", ")}`)
  for (const rule of rules) {
    if (rule.length !== 1)
      failures.push(`horizontal rule at y=${rule[0]} is ${rule.length} device px tall`)
    const y = rule[0]
    for (const neighbour of [y - 1, y + 1]) {
      if (neighbour < 0 || neighbour >= image.height) continue
      const { color, fraction } = modeColor(image, neighbour, x0, x1)
      if (fraction > 0.9 && same(color, HAIRLINE))
        failures.push(`horizontal rule at y=${y} bleeds into adjacent row ${neighbour}`)
    }
  }

  const footerRows = []
  for (let y = 760; y < image.height; y += 1) {
    const { color, fraction } = modeColor(image, y, x0, x1)
    if (fraction > 0.9 && same(color, HAIRLINE)) footerRows.push(y)
  }
  const footerRules = []
  for (const y of footerRows) {
    if (footerRules.length > 0 && footerRules.at(-1).at(-1) === y - 1) footerRules.at(-1).push(y)
    else footerRules.push([y])
  }
  if (footerRules.length !== 1 || footerRules[0].length !== 1)
    failures.push(`footer rule is not a single device-pixel row: ${footerRules.map((r) => r.join("-")).join(", ")}`)

  const expectedDivider = Math.floor(240 * dpr) - 1
  const dividerTop = Math.ceil(160 * dpr)
  const dividerBottom = Math.round(HEIGHT - 32 * dpr) - 4
  let dividerColumns = []
  for (let x = expectedDivider - 2; x <= expectedDivider + 2; x += 1) {
    let hits = 0
    for (let y = dividerTop; y < dividerBottom; y += 1)
      if (same(rgb(image, x, y), HAIRLINE)) hits += 1
    if (hits / (dividerBottom - dividerTop) > 0.95) dividerColumns.push(x)
  }
  if (dividerColumns.length !== 1)
    failures.push(`sidebar divider near x=${expectedDivider} is not one crisp column: [${dividerColumns.join(", ")}]`)
  for (const x of dividerColumns) {
    for (const neighbour of [x - 1, x + 1]) {
      let hits = 0
      for (let y = dividerTop; y < dividerBottom; y += 1)
        if (same(rgb(image, neighbour, y), HAIRLINE)) hits += 1
      if (hits > 2)
        failures.push(`sidebar divider at x=${x} bleeds into column ${neighbour}`)
    }
  }
  return { failures, hairlineRows, dividerColumns }
}

function checkSelection(image, dpr, rules) {
  const failures = []
  const sidebar = Math.floor(240 * dpr)
  const headerRule = Math.max(...rules.hairlineRows.filter((y) => y < 250))
  // (sidebar + 11 dp) is inside the 6 dp inset and left of the 16 dp icon.
  const x = Math.round((240 + 11) * dpr)
  const selection = rgb(image, x, Math.round(headerRule + 20 * dpr))
  const background = rgb(image, x, headerRule + 1)
  if (same(selection, background) || same(selection, HAIRLINE)) {
    failures.push(`could not sample the selected-row colour at x=${x}: got ${key(selection)}`)
    return { failures, selection, x }
  }
  // Locate the contiguous selected block after Ctrl+A (trim corners below).
  let first = -1
  let last = -1
  for (let y = headerRule + 1; y < image.height - Math.ceil(32 * dpr); y += 1) {
    if (same(rgb(image, x, y), selection, TOLERANCE)) {
      if (first < 0) first = y
      last = y
    } else if (first >= 0 && y - last > 2) {
      break
    }
  }
  if (first < 0)
    failures.push(`no selected rows found at x=${x}`)
  else {
    let seams = []
    for (let y = first + 4; y <= last - 4; y += 1) {
      if (!same(rgb(image, x, y), selection, TOLERANCE))
        seams.push(y)
    }
    if (seams.length > 0)
      failures.push(`selection seam inside y=${first}..${last}: ${seams.slice(0, 8).join(", ")}`)
  }
  // Left inset: at a row centre the first selection pixel should be near
  // sidebar + 6 dp (rounded corner means probe the middle of the block).
  if (first >= 0) {
    const mid = Math.floor((first + last) / 2)
    let leftEdge = -1
    for (let scan = sidebar + 1; scan < sidebar + Math.ceil(16 * dpr); scan += 1) {
      if (same(rgb(image, scan, mid), selection, TOLERANCE)) { leftEdge = scan; break }
    }
    const expected = sidebar + 6 * dpr
    if (leftEdge < 0 || Math.abs(leftEdge - expected) > 1.5)
      failures.push(`selection left inset is ${leftEdge - sidebar}px, expected about ${(6 * dpr).toFixed(1)}px`)
  }
  return { failures, selection, x, first, last }
}

const files = readdirSync(directory)
  .filter((name) => /^audit-\d+(_\d+)?(-gpu)?\.png$/.test(name))
  .sort()
if (files.length === 0) {
  console.error(`no audit captures in ${directory}; run audit.ps1 first`)
  process.exit(1)
}

let failed = 0
for (const name of files) {
  const match = name.match(/^audit-(\d+)(?:_(\d+))?(-gpu)?\.png$/)
  const dpr = Number(match[2] ? `${match[1]}.${match[2]}` : match[1])
  const image = decode(join(directory, name))
  const issues = []
  if (image.width !== WIDTH || image.height !== HEIGHT)
    issues.push(`capture is ${image.width}x${image.height}, expected ${WIDTH}x${HEIGHT}`)
  const rules = image.width === WIDTH && image.height === HEIGHT
    ? checkRules(image, dpr) : { failures: [], hairlineRows: [], dividerColumns: [] }
  issues.push(...rules.failures)
  const selection = image.width === WIDTH && image.height === HEIGHT && rules.hairlineRows.length > 0
    ? checkSelection(image, dpr, rules) : { failures: [] }
  issues.push(...selection.failures)
  if (issues.length === 0) {
    console.log(`${name}: PASS (dpr ${dpr}, rules y=${rules.hairlineRows.join(",")}, divider x=${rules.dividerColumns.join(",")}, selection y=${selection.first}..${selection.last})`)
  } else {
    failed += 1
    console.log(`${name}: FAIL (dpr ${dpr})`)
    for (const issue of issues) console.log(`  - ${issue}`)
  }
}
if (failed > 0) {
  console.log(`\n${failed} capture(s) failed.`)
  process.exit(1)
}
console.log(`\nAll ${files.length} captures passed.`)
