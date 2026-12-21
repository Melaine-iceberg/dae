// Compares each `<case>-old.png` / `<case>-new.png` pair from the glass
// harness pixel by pixel and reports the largest difference.
//
// Reading PNGs without a dependency: the harness writes 8-bit RGBA, so the
// scanline filter is undone here by hand. That is enough for a pass/fail gate
// and keeps the check runnable on a machine with no npm install.

import { readFileSync } from "node:fs"
import { join } from "node:path"
import { inflateSync } from "node:zlib"

const CASES = ["light-100", "dark-100", "light-150", "dark-150"]
/// A pair passes when no channel differs by more than this. The two paths
/// antialias the silhouette differently — a rasterised rounded rectangle
/// against an analytic SDF — so they are not expected to be bit-identical
/// along the edge; anything inside the plate must match.
const TOLERANCE = 2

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

  let worst = 0
  let differing = 0
  const total = before.width * before.height
  for (let index = 0; index < total; index += 1) {
    let delta = 0
    for (let channel = 0; channel < 3; channel += 1) {
      const a = before.pixels[index * before.channels + channel]
      const b = after.pixels[index * after.channels + channel]
      delta = Math.max(delta, Math.abs(a - b))
    }
    if (delta > 0) differing += 1
    if (delta > worst) worst = delta
  }

  const share = ((differing / total) * 100).toFixed(2)
  const verdict = worst <= TOLERANCE ? "PASS" : "FAIL"
  if (verdict === "FAIL") failed += 1
  console.log(`${name}: ${verdict} — max delta ${worst}, ${differing} px differ (${share}%)`)
}

console.log(failed === 0 ? "\nAll cases match." : `\n${failed} case(s) need attention.`)
process.exit(failed === 0 ? 0 : 1)
