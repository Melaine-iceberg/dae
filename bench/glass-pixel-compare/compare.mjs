// Compares each `<case>-old.png` / `<case>-new.png` pair from the glass
// harness. Every pixel away from the rounded silhouette must match within
// `TOLERANCE`; only a one-device-pixel band along the boundary may differ,
// because the old raster mask is hard-edged while the SDF antialiases it.
// The filename's DPR suffix selects the expected silhouette geometry, so a
// mislabelled or mis-scaled capture cannot hide in the edge band.
//
// Reading PNGs without a dependency: the harness writes 8-bit RGBA, so the
// scanline filter is undone here by hand. That is enough for a pass/fail gate
// and keeps the check runnable on a machine with no npm install.

import { readFileSync } from "node:fs"
import { join } from "node:path"
import { inflateSync } from "node:zlib"

const CASES = ["light-100", "dark-100", "light-150", "dark-150"]
/// Away from the silhouette a pair passes when no channel differs by more than
/// this. Along the boundary only `EDGE_BAND` device pixels are exempt from the
/// tolerance, where the hard raster mask and the analytic SDF necessarily
/// disagree on coverage by a fraction of a pixel.
const TOLERANCE = 2
const EDGE_BAND = 1.0

/// Signed distance from the plate's rounded-rectangle edge, in device pixels.
/// These are the harness geometry constants, multiplied by the capture DPR:
/// a 240x160 dp window with a 160x100 plate at (40, 30) and a 12 dp corner.
function plateDistance(x, y, dpr) {
  const halfWidth = 80 * dpr
  const halfHeight = 50 * dpr
  const radius = 12 * dpr
  const px = x + 0.5 - 120 * dpr
  const py = y + 0.5 - 80 * dpr
  const qx = Math.abs(px) - halfWidth + radius
  const qy = Math.abs(py) - halfHeight + radius
  const outside = Math.hypot(Math.max(qx, 0), Math.max(qy, 0))
  const inside = Math.min(Math.max(qx, qy), 0)
  return outside + inside - radius
}

function decode(path) {
  const bytes = readFileSync(path)
  let offset = 8
  let width = 0
  let height = 0
  let bitDepth = 0
  let colorType = 0
  const idat = []
  while (offset < bytes.length) {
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
        default: throw new Error(`${path}: unknown filter ${filter}`)
      }
      out[x] = value & 0xff
    }
  }
  return { width, height, channels, pixels }
}

/// Node's zlib, so the script needs no dependency of its own.
const directory = process.argv[2] ?? "out"
let failed = 0

for (const name of CASES) {
  let before
  let after
  try {
    before = decode(join(directory, `${name}-old.png`))
    after = decode(join(directory, `${name}-new.png`))
  } catch (error) {
    console.log(`${name}: SKIPPED — ${error.message}`)
    failed += 1
    continue
  }

  if (before.width !== after.width || before.height !== after.height) {
    console.log(`${name}: FAILED — size ${before.width}x${before.height} vs ${after.width}x${after.height}`)
    failed += 1
    continue
  }

  const dpr = Number(name.split("-")[1]) / 100
  const expectedWidth = Math.round(240 * dpr)
  const expectedHeight = Math.round(160 * dpr)
  if (before.width !== expectedWidth || before.height !== expectedHeight) {
    console.log(`${name}: FAILED — capture ${before.width}x${before.height} does not match ${dpr * 100}% DPR (${expectedWidth}x${expectedHeight})`)
    failed += 1
    continue
  }

  let interiorWorst = 0
  let interiorDiffering = 0
  let edgeWorst = 0
  let edgeDiffering = 0
  let worstAt = ""
  const total = before.width * before.height
  for (let index = 0; index < total; index += 1) {
    let delta = 0
    for (let channel = 0; channel < 3; channel += 1) {
      const a = before.pixels[index * before.channels + channel]
      const b = after.pixels[index * after.channels + channel]
      delta = Math.max(delta, Math.abs(a - b))
    }
    if (delta <= TOLERANCE)
      continue
    const x = index % before.width
    const y = Math.floor(index / before.width)
    const distance = Math.abs(plateDistance(x, y, dpr))
    if (distance <= EDGE_BAND) {
      edgeDiffering += 1
      if (delta > edgeWorst)
        edgeWorst = delta
    } else {
      interiorDiffering += 1
      if (delta > interiorWorst) {
        interiorWorst = delta
        worstAt = ` at ${x},${y} (${distance.toFixed(2)} px from edge)`
      }
    }
  }

  const verdict = interiorDiffering === 0 ? "PASS" : "FAIL"
  if (verdict === "FAIL") failed += 1
  console.log(`${name}: ${verdict} — interior max delta ${interiorWorst}${worstAt}; edge max delta ${edgeWorst} over ${edgeDiffering} px`)
}

console.log(failed === 0 ? "\nAll cases match away from the antialiased edge." : `\n${failed} case(s) need attention.`)
process.exit(failed === 0 ? 0 : 1)
