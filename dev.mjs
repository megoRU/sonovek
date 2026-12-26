import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, linkSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { delimiter, isAbsolute, join } from "node:path";
import { fileURLToPath } from "node:url";

function findShaderCompiler() {
  const arch = process.arch === "ia32" ? "x86" : process.arch;
  const roots = [process.env.WindowsSdkDir, process.env["ProgramFiles(x86)"] && join(
    process.env["ProgramFiles(x86)"], "Windows Kits", "10",
  )];
  for (const root of roots.filter(Boolean)) {
    const bin = join(root, "bin");
    if (!existsSync(bin)) continue;
    const versions = readdirSync(bin);
    versions.sort((a, b) => b.localeCompare(a, "en", { numeric: true }));
    for (const version of versions) {
      const compiler = join(bin, version, arch, "fxc.exe");
      if (existsSync(compiler)) return compiler;
    }
  }
}

const cwd = fileURLToPath(new URL(".", import.meta.url));
const env = { ...process.env, RUSTUP_AUTO_INSTALL: "0" };
const registry = join(env.CARGO_HOME || join(homedir(), ".cargo"), "registry");
const index = "index.crates.io-1949cf8c6b5b557f";
const lock = readFileSync(join(cwd, "Cargo.lock"), "utf8");

// The local Cargo cache may retain unpacked crates after removing their archives.
// Only override the exact registry versions in the lockfile for this invocation.
const paths = [];
for (const [, name, version] of lock.matchAll(
  /^name = "(cpal|rubato)"\r?\nversion = "([^"]+)"\r?\nsource = "registry\+/gm,
)) {
  const dir = name + "-" + version;
  const src = join(registry, "src", index, dir);
  if (existsSync(join(registry, "cache", index, dir + ".crate"))) continue;
  if (existsSync(join(src, ".cargo-ok"))) paths.push(src.replaceAll("\\", "/"));
}

if (process.platform === "win32" && !env.GPUI_FXC_PATH) {
  const compiler = findShaderCompiler();
  if (compiler) env.GPUI_FXC_PATH = compiler;
}

if (process.argv[2] === "--hmr") {
  await startHmr();
} else {
  const args = ["run", "--bin", "sonovek", "--locked", "--offline"];
  if (paths.length) args.push("--config", "paths=" + JSON.stringify(paths));
  const result = spawnSync("cargo", args, { cwd, env, stdio: "inherit" });
  if (result.error) console.error(result.error.message);
  process.exitCode = result.status ?? 1;
}

async function startHmr() {
  // dx invokes rustc from dependency directories as well as the project.
  // Ignore their rust-toolchain.toml files and never download a toolchain.
  env.CARGO_NET_OFFLINE = "true";
  if (process.platform === "win32") env.RUSTUP_TOOLCHAIN = "stable";
  const hmrArgs = process.argv.slice(3);
  const commandArgs = [
    "serve", "--desktop", "--bin", "sonovek", "--hot-patch", "--features", "hot-reload",
    "--locked", "--addr", "127.0.0.1", "--open=false",
  ];
  if (process.platform === "win32") {
    // Local ThinLTO introduces anonymous LLVM symbols that dx's Windows fat link cannot resolve.
    const rustcArgs = hmrArgs.findIndex((arg) => arg === "--rustc-args" || arg.startsWith("--rustc-args="));
    if (rustcArgs === -1) {
      commandArgs.push("--rustc-args=-Clto=off");
    } else {
      const value = hmrArgs[rustcArgs] === "--rustc-args" ? rustcArgs + 1 : rustcArgs;
      if (value < hmrArgs.length) hmrArgs[value] += " -Clto=off";
    }
  }
  commandArgs.push(...hmrArgs);
  const { serve } = await import("./scripts/hmr.mjs");
  if (process.platform !== "win32") return serve(commandArgs, cwd, env, paths);

  // dx 0.7 не перехватывает вызовы rustc в Cargo 1.100. Для GPUI нужен
  // rustc >= 1.100, причём dx вызывает его напрямую при сборке патча.
  // Подменяем только cargo в PATH дочернего процесса, оставляя единый rustc.
  const cargo = execFileSync("rustup", ["which", "--toolchain", "1.99.0", "cargo"],
    { cwd, env, encoding: "utf8" }).trim();
  // Windows сначала ищет cargo.exe рядом с dx.exe (обычно в .cargo/bin).
  const dx = process.env.PATH.split(delimiter)
    .filter(isAbsolute)
    .map(dir => join(dir, "dx.exe"))
    .find(existsSync);
  if (!dx) throw Error("Для HMR нужен Dioxus CLI 0.7.12 (dx.exe в PATH)");
  const bin = mkdtempSync(join(tmpdir(), "sonovek-cargo-"));
  try {
    linkSync(cargo, join(bin, "cargo.exe"));
    const localDx = join(bin, "dx.exe");
    linkSync(dx, localDx);
    await serve(commandArgs, cwd, env, paths, localDx);
  } finally {
    rmSync(bin, { recursive: true, force: true, maxRetries: 3 });
  }
}
