// Runs the same per-file qmllint gate as CI. Qt 6.12's qmllint takes files,
// not directories, and the synthesized `dae` QML module only exists in Cargo's
// build output; the build script has both, so ask it through cargo check.
import { spawnSync } from "node:child_process"

const cargo = process.env.CARGO ?? "cargo"
const result = spawnSync(cargo, ["check", "-p", "dae-app"], {
  stdio: "inherit",
  env: { ...process.env, DAE_QML_LINT: "1" },
})
if (result.error) {
  console.error(`lint:qml: ${result.error.message}`)
  process.exit(1)
}
process.exit(result.status ?? 1)
