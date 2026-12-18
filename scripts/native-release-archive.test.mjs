import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve, win32 } from "node:path";
import test from "node:test";

import { missingCapability, suiteOf } from "./lib/capabilities.mjs";

const root = resolve(import.meta.dirname, "..");
const buildRelease = join(root, "scripts/build-native-release.sh");
const smokeArchive = join(root, "release/ffmpeg-lgpl/smoke-archive.sh");
const version = captured(
  /^version = "([^"]+)"$/m,
  readFileSync(join(root, "Cargo.toml"), "utf8"),
);

/**
 * @param {RegExp} pattern
 * @param {string} text
 */
function captured(pattern, text) {
  const match = pattern.exec(text);
  if (match === null) throw new Error(`${pattern} does not match`);
  return match[1];
}

function run(command, args, options = {}) {
  return spawnSync(command, args, { encoding: "utf8", ...options });
}

const onWindows = process.platform === "win32";

// Windows ignores shebangs, so Git Bash's bash runs the script there.
function script(path, args, options) {
  return onWindows
    ? run("bash", [path, ...args], options)
    : run(path, args, options);
}

function plan(mode, target) {
  return script(buildRelease, [mode, target], {
    env: { ...process.env, ALPHA2_RELEASE_PLAN: "1" },
  });
}

test("every target releases one bundled archive", () => {
  for (const [target, extension] of [
    ["linux-x64", "tar.gz"],
    ["linux-arm64", "tar.gz"],
    ["macos-arm64", "tar.gz"],
    ["win-x64", "zip"],
  ]) {
    const result = plan("bundled", target);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.stdout.trim().split("\n"), [
      `alpha2-${version}-${target}-bundled.${extension}`,
    ]);
  }
  const own = script(buildRelease, [], {
    env: { ...process.env, ALPHA2_RELEASE_PLAN: "1" },
  });
  assert.equal(own.status, 0, own.stderr);
  assert.match(own.stdout.trim(), /^alpha2-[^/]+-bundled\.(tar\.gz|zip)$/);
  for (const mode of ["thin", "all"]) {
    const refused = plan(mode, "linux-x64");
    assert.notEqual(refused.status, 0, `${mode} is refused`);
    assert.match(
      refused.stderr,
      mode === "thin"
        ? /thin archives were removed: .*cargo install alpha2-host/
        : /usage: build-native-release\.sh \[bundled\] \[target\]/,
    );
  }
});

const cc = run("cc", ["--version"]).status === 0;
const elfFixtures =
  process.platform !== "linux"
    ? "the fixture bundles are ELF; smoke-archive.sh runs on each release runner"
    : !cc
      ? "no C compiler to build the fixture bundle"
      : false;

function fixtureSources(scratch) {
  const source = join(scratch, "src");
  mkdirSync(source, { recursive: true });
  writeFileSync(
    join(source, "filter.c"),
    "int fixture_filter(void) { return 11; }\n",
  );
  writeFileSync(
    join(source, "device.c"),
    "int fixture_filter(void);\nint fixture_device(void) { return fixture_filter() + 51; }\n",
  );
  writeFileSync(
    join(source, "main.c"),
    [
      "#include <stdio.h>",
      "#include <string.h>",
      "int fixture_device(void);",
      "int main(int argc, char **argv) {",
      "  const char *name = strrchr(argv[0], '/');",
      '  printf("usage: %s %d\\n", name ? name + 1 : argv[0], fixture_device());',
      "  return 2;",
      "}",
      "",
    ].join("\n"),
  );
  return source;
}

function succeed(command, args) {
  const result = run(command, args);
  assert.equal(result.status, 0, result.stderr);
}

// libavdevice needs libavfilter but has no RUNPATH of its own; `direct` makes the executables need
// libavfilter so their RUNPATH reaches it.
function elfBundle(scratch, target, { direct, schema = true }) {
  const name = `alpha2-${version}-${target}-bundled`;
  const package_ = join(scratch, "build", name);
  const lib = join(package_, "lib");
  const bin = join(package_, "bin");
  mkdirSync(lib, { recursive: true });
  mkdirSync(bin, { recursive: true });
  const source = fixtureSources(scratch);
  const compile = (args) => succeed("cc", args);
  compile([
    "-shared",
    "-fPIC",
    "-Wl,-soname,libavfilter.so.11",
    "-o",
    join(lib, "libavfilter.so.11"),
    join(source, "filter.c"),
  ]);
  compile([
    "-shared",
    "-fPIC",
    "-Wl,-soname,libavdevice.so.62",
    "-o",
    join(lib, "libavdevice.so.62"),
    join(source, "device.c"),
    `-L${lib}`,
    "-l:libavfilter.so.11",
  ]);
  compile([
    "-o",
    join(bin, "alpha2"),
    join(source, "main.c"),
    `-L${lib}`,
    "-l:libavdevice.so.62",
    ...(direct ? ["-Wl,--no-as-needed", "-l:libavfilter.so.11"] : []),
    "-Wl,--enable-new-dtags",
    "-Wl,-rpath,$ORIGIN/../lib",
  ]);
  copyFileSync(join(bin, "alpha2"), join(bin, "alpha2-host"));
  chmodSync(join(bin, "alpha2-host"), 0o755);
  if (schema) schemaTree(package_);
  const archive = join(scratch, `${name}.tar.gz`);
  const tar = run("tar", ["-czf", archive, "-C", join(scratch, "build"), name]);
  assert.equal(tar.status, 0, tar.stderr);
  return { archive, lib };
}

function schemaTree(package_) {
  const reference = join(package_, "share/alpha2/schema/reference");
  mkdirSync(reference, { recursive: true });
  writeFileSync(
    join(package_, "share/alpha2/schema/project.v1.schema.json"),
    "{}",
  );
  writeFileSync(join(reference, "index.json"), "{}");
}

function withScratch(body) {
  const scratch = mkdtempSync(join(tmpdir(), "alpha2-archive-test-"));
  try {
    body(scratch);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

test(
  "a self-contained bundle passes the smoke run",
  { skip: elfFixtures },
  () => {
    withScratch((scratch) => {
      const { archive } = elfBundle(scratch, "linux-x64", { direct: true });
      const result = run(smokeArchive, [archive, "linux-x64", "--loader-only"]);
      assert.equal(result.status, 0, result.stderr);
      assert.match(
        result.stdout,
        /smoke-tested .* without a loader environment/,
      );
    });
  },
);

test(
  "a bundle without the engine's schemas fails the smoke run",
  { skip: elfFixtures },
  () => {
    withScratch((scratch) => {
      const { archive } = elfBundle(scratch, "linux-x64", {
        direct: true,
        schema: false,
      });
      const result = run(smokeArchive, [archive, "linux-x64", "--loader-only"]);
      assert.notEqual(result.status, 0, result.stdout);
      assert.match(
        result.stderr,
        /it has no share\/alpha2\/schema\/project\.v1\.schema\.json/,
      );
    });
  },
);

test(
  "a bundle whose RUNPATH misses a dependency fails the smoke run, however the caller's loader environment is set",
  { skip: elfFixtures },
  () => {
    withScratch((scratch) => {
      const { archive, lib } = elfBundle(scratch, "linux-x64", {
        direct: false,
      });
      const hidden = run(
        join(scratch, `build/alpha2-${version}-linux-x64-bundled/bin/alpha2`),
        [],
        {
          env: { ...process.env, LD_LIBRARY_PATH: lib },
        },
      );
      assert.match(hidden.stdout, /usage: alpha2/);

      const result = run(
        smokeArchive,
        [archive, "linux-x64", "--loader-only"],
        {
          env: { ...process.env, LD_LIBRARY_PATH: lib },
        },
      );
      assert.notEqual(result.status, 0, result.stdout);
      for (const name of ["alpha2", "alpha2-host"]) {
        assert.match(
          result.stderr,
          new RegExp(
            `bin/${name} does not load from the unpacked archive:\n.*libavfilter\\.so\\.11: cannot open shared object file`,
          ),
        );
      }
    });
  },
);

function stubOtool(scratch, installName) {
  const stubs = join(scratch, "stubs");
  mkdirSync(stubs, { recursive: true });
  const otool = join(stubs, "otool");
  writeFileSync(
    otool,
    [
      "#!/bin/sh",
      'echo "$2:"',
      `echo "	${installName} (compatibility version 62.0.0, current version 62.11.100)"`,
      'echo "	/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1351.0.0)"',
      "",
    ].join("\n"),
  );
  chmodSync(otool, 0o755);
  // The macOS branch unsets only DYLD_*, so a caller's LD_LIBRARY_PATH would leak in.
  /** @type {NodeJS.ProcessEnv} */
  const env = { ...process.env, PATH: `${stubs}:${process.env.PATH}` };
  delete env.LD_LIBRARY_PATH;
  return env;
}

test(
  "a macOS bundle passes only when every FFmpeg install name is @rpath-relative",
  { skip: elfFixtures },
  () => {
    withScratch((scratch) => {
      const { archive } = elfBundle(scratch, "macos-arm64", { direct: true });
      const rpath = run(
        smokeArchive,
        [archive, "macos-arm64", "--loader-only"],
        {
          env: stubOtool(scratch, "@rpath/libavcodec.62.dylib"),
        },
      );
      assert.equal(rpath.status, 0, rpath.stderr);

      const homebrew = run(
        smokeArchive,
        [archive, "macos-arm64", "--loader-only"],
        {
          env: stubOtool(
            scratch,
            "/opt/homebrew/opt/ffmpeg/lib/libavcodec.62.dylib",
          ),
        },
      );
      assert.notEqual(homebrew.status, 0, homebrew.stdout);
      assert.match(
        homebrew.stderr,
        /bin\/alpha2 links FFmpeg by a path the archive does not control:\n\/opt\/homebrew\/opt\/ffmpeg\/lib\/libavcodec\.62\.dylib/,
      );
    });
  },
);

const machoFixtures =
  process.platform !== "darwin"
    ? "the Mach-O fixture bundle is built by a Mac's own toolchain"
    : !cc
      ? missingCapability(
          "c-compiler",
          suiteOf(import.meta.url),
          "no C compiler to build the Mach-O fixture bundle",
        )
      : false;

// Without `rpath`, libraries keep absolute install names, as a Homebrew-linked library would.
function machoBundle(scratch, { rpath }) {
  const name = `alpha2-${version}-macos-arm64-bundled`;
  const package_ = join(scratch, "build", name);
  const lib = join(package_, "lib");
  const bin = join(package_, "bin");
  mkdirSync(lib, { recursive: true });
  mkdirSync(bin, { recursive: true });
  const source = fixtureSources(scratch);
  const library = (file, sources) => {
    const path = join(lib, file);
    succeed("cc", ["-dynamiclib", "-o", path, ...sources]);
    if (rpath) succeed("install_name_tool", ["-id", `@rpath/${file}`, path]);
    return path;
  };
  const filter = library("libavfilter.11.dylib", [join(source, "filter.c")]);
  const device = library("libavdevice.62.dylib", [
    join(source, "device.c"),
    filter,
  ]);
  succeed("cc", [
    "-o",
    join(bin, "alpha2"),
    join(source, "main.c"),
    device,
    "-Wl,-rpath,@executable_path/../lib",
  ]);
  copyFileSync(join(bin, "alpha2"), join(bin, "alpha2-host"));
  chmodSync(join(bin, "alpha2-host"), 0o755);
  schemaTree(package_);
  const archive = join(scratch, `${name}.tar.gz`);
  succeed("tar", ["-czf", archive, "-C", join(scratch, "build"), name]);
  return archive;
}

test(
  "a macOS bundle of Mach-O files passes only when every FFmpeg install name is @rpath-relative",
  { skip: machoFixtures },
  () => {
    withScratch((scratch) => {
      const archive = machoBundle(join(scratch, "rpath"), { rpath: true });
      const passed = run(smokeArchive, [
        archive,
        "macos-arm64",
        "--loader-only",
      ]);
      assert.equal(passed.status, 0, passed.stderr);
      assert.match(
        passed.stdout,
        /smoke-tested .* without a loader environment/,
      );
    });
    withScratch((scratch) => {
      // The build folder still exists, so only the install names reveal the outside dependency.
      const archive = machoBundle(join(scratch, "absolute"), { rpath: false });
      const failed = run(smokeArchive, [
        archive,
        "macos-arm64",
        "--loader-only",
      ]);
      assert.notEqual(failed.status, 0, failed.stdout);
      assert.match(
        failed.stderr,
        /bin\/alpha2 links FFmpeg by a path the archive does not control:\n\/.*\/lib\/libavdevice\.62\.dylib/,
      );
    });
  },
);

// A Git Bash stand-in on POSIX (`uname` reports MINGW64), or Git Bash with a minimal PATH on
// Windows.
function fakeGitBash(scratch) {
  const bin = join(scratch, "git-bash");
  mkdirSync(bin, { recursive: true });
  const programFiles = join(scratch, "Program Files");
  mkdirSync(programFiles, { recursive: true });
  executable(join(bin, "cargo"), "#!/bin/sh\nexit 0\n");
  if (onWindows) {
    const folders = new Set([bin, win32.dirname(process.execPath)]);
    for (const tool of ["bash", ...basicTools]) {
      const found = run("cygpath", ["-w", sh(`command -v ${tool}`)]);
      assert.equal(found.status, 0, `${tool}: ${found.stderr}`);
      folders.add(win32.dirname(found.stdout.trim()));
    }
    return {
      programFiles,
      shownProgramFiles: sh(`cygpath -u '${programFiles}'`),
      env: {
        PATH: [...folders].join(";"),
        PROGRAMFILES: programFiles,
        HOME: scratch,
      },
    };
  }
  for (const tool of basicTools) {
    const found = sh(`command -v ${tool}`);
    assert.ok(found, `${tool} is on this host`);
    symlinkSync(found, join(bin, tool));
  }
  symlinkSync(process.execPath, join(bin, "node"));
  executable(
    join(bin, "uname"),
    '#!/bin/sh\ncase "$1" in -s) echo MINGW64_NT-10.0-26100 ;; -m) echo x86_64 ;; esac\n',
  );
  executable(join(bin, "cygpath"), '#!/bin/sh\nshift\nprintf "%s\\n" "$1"\n');
  return {
    programFiles,
    shownProgramFiles: programFiles,
    env: { PATH: bin, PROGRAMFILES: programFiles, HOME: scratch },
  };
}

function sh(command) {
  return run("sh", ["-c", command]).stdout.trim();
}

const basicTools = [
  "awk",
  "basename",
  "cat",
  "dirname",
  "find",
  "grep",
  "mkdir",
  "rm",
  "sed",
  "sort",
  "tr",
];

// Packaging finds these regardless of PATH, so tests that need them missing cannot run.
const installedLlvm =
  onWindows && existsSync("C:\\Program Files\\LLVM\\bin\\llvm-readobj.exe");
const installedSevenZip =
  onWindows && existsSync("C:\\Program Files\\7-Zip\\7z.exe");

function executable(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text);
  chmodSync(path, 0o755);
}

function fakeReadobj(path, imported) {
  executable(
    path,
    `#!/bin/sh\necho "Import {"\necho "  Name: ${imported}"\necho "}"\n`,
  );
}

test("Windows packaging finds LLVM and 7-Zip in their installers' default folders, as the SDK fetch does", () => {
  withScratch((scratch) => {
    const { programFiles, shownProgramFiles, env } = fakeGitBash(scratch);
    fakeReadobj(
      join(programFiles, "LLVM/bin/llvm-readobj.exe"),
      "KERNEL32.dll",
    );
    executable(join(programFiles, "7-Zip/7z.exe"), "#!/bin/sh\nexit 0\n");
    const result = script(buildRelease, ["bundled", "win-x64"], {
      env: { ...env, ALPHA2_RELEASE_CHECK_TOOLS: "1" },
    });
    assert.equal(result.status, 0, result.stderr);
    assert.match(
      result.stdout,
      new RegExp(
        `llvm-readobj: ${shownProgramFiles}/LLVM/bin/llvm-readobj\\.exe`,
      ),
    );
    assert.match(
      result.stdout,
      new RegExp(`7z: ${shownProgramFiles}/7-Zip/7z\\.exe`),
    );
  });
});

test(
  "Windows packaging without LLVM or 7-Zip stops before the SDK fetch and the build, naming both",
  {
    skip:
      (installedLlvm || installedSevenZip) &&
      "this machine has LLVM or 7-Zip in C:\\Program Files, where packaging finds them",
  },
  () => {
    withScratch((scratch) => {
      const { env } = fakeGitBash(scratch);
      const result = script(buildRelease, ["bundled", "win-x64"], { env });
      assert.notEqual(result.status, 0, result.stdout);
      assert.match(
        result.stderr,
        /^packaging win-x64 needs these tools .*: llvm-readobj\(LLVM\) 7z\(7-Zip\)$/m,
      );
      assert.doesNotMatch(result.stderr, /curl|fetch|cargo/);
    });
  },
);

test("the PE import check reads imports with an llvm-readobj found only in Program Files, and fails when it cannot read them", () => {
  withScratch((scratch) => {
    const { programFiles, env } = fakeGitBash(scratch);
    const dir = join(scratch, "bin");
    mkdirSync(dir);
    writeFileSync(join(dir, "alpha2.exe"), "");
    const checkPeImports = join(
      root,
      "release/ffmpeg-lgpl/check-pe-imports.sh",
    );

    if (!installedLlvm) {
      const absent = script(checkPeImports, [dir], { env });
      assert.notEqual(absent.status, 0, "no llvm-readobj is no pass");
      assert.match(absent.stderr, /needs llvm-readobj/);
    }

    const readobj = join(programFiles, "LLVM/bin/llvm-readobj.exe");
    fakeReadobj(readobj, "libwinpthread-1.dll");
    const foreign = script(checkPeImports, [dir], { env });
    assert.notEqual(foreign.status, 0, foreign.stdout);
    assert.match(
      foreign.stderr,
      /alpha2\.exe imports libwinpthread-1\.dll, which is neither shipped beside it nor part of Windows/,
    );

    fakeReadobj(readobj, "KERNEL32.dll");
    assert.equal(script(checkPeImports, [dir], { env }).status, 0);

    executable(
      readobj,
      '#!/bin/sh\necho "llvm-readobj: not a PE file" >&2\nexit 1\n',
    );
    const unreadable = script(checkPeImports, [dir], { env });
    assert.notEqual(unreadable.status, 0, "an unreadable file is no pass");
    assert.match(
      unreadable.stderr,
      /could not list the imports of alpha2\.exe/,
    );
  });
});

// A macOS stand-in whose install_name_tool, otool and codesign keep rpaths in a sidecar file.
function fakeMacRelease(scratch) {
  const ws = join(scratch, "workspace");
  const stubs = join(scratch, "stubs");
  const sdk = join(scratch, "sdk");
  for (const dir of [
    "scripts/lib",
    "release/ffmpeg-lgpl",
    "target/release",
    "sdk/lib",
    "sdk/licenses/FFmpeg",
    "sdk/licenses/zlib",
    "sdk/licenses/dav1d",
    "sdk/licenses/opus",
    "sdk/licenses/libvpx",
    "sdk/licenses/SVT-AV1",
  ])
    mkdirSync(join(dir.startsWith("sdk") ? scratch : ws, dir), {
      recursive: true,
    });
  for (const file of [
    "Cargo.toml",
    "LICENSE.md",
    "THIRD_PARTY_NOTICES.md",
    "release/ffmpeg-lgpl/manifest.toml",
    "scripts/build-native-release.sh",
    "scripts/lib/windows-tools.sh",
  ])
    copyFileSync(join(root, file), join(ws, file));
  chmodSync(join(ws, "scripts/build-native-release.sh"), 0o755);
  mkdirSync(join(ws, "schema/reference"), { recursive: true });
  writeFileSync(join(ws, "schema/project.v1.schema.json"), "{}");
  writeFileSync(join(ws, "schema/reference/index.json"), '{"topics":[]}');
  for (const name of ["FFmpeg", "zlib", "dav1d", "opus", "libvpx", "SVT-AV1"])
    writeFileSync(join(sdk, "licenses", name, "LICENSE"), "");
  for (const lib of ["libavcodec.62.dylib", "libswscale.9.dylib"])
    writeFileSync(join(sdk, "lib", lib), "");
  executable(
    join(ws, "scripts/fetch-ffmpeg-sdk.sh"),
    `#!/bin/sh\necho "${sdk}"\n`,
  );
  executable(
    join(ws, "scripts/lib/check-rust-toolchain.sh"),
    '#!/bin/sh\nprintf "rustc 1.99.0 (stub)\\nrelease: 1.99.0\\n"\n',
  );
  writeFileSync(
    join(ws, "scripts/crate-licenses.mjs"),
    [
      'import { writeFileSync } from "node:fs";',
      "const args = process.argv.slice(2);",
      'writeFileSync(args[args.indexOf("--out") + 1], args.slice(4).join(" "));',
      "",
    ].join("\n"),
  );
  executable(
    join(ws, "release/ffmpeg-lgpl/verify-runtime.sh"),
    "#!/bin/sh\nexit 0\n",
  );
  executable(
    join(ws, "release/ffmpeg-lgpl/smoke-archive.sh"),
    "#!/bin/sh\nexit 0\n",
  );
  const report = captured(
    /^report = "(.*)"$/m,
    read(join(ws, "release/ffmpeg-lgpl/manifest.toml")).split(
      "[assets.macos-arm64]",
    )[1],
  );
  const tag = captured(
    /^release_tag = "(.*)"$/m,
    read(join(ws, "release/ffmpeg-lgpl/manifest.toml")),
  );
  mkdirSync(join(scratch, "cache", tag, "downloads"), { recursive: true });
  writeFileSync(join(scratch, "cache", tag, "downloads", report), "");

  executable(
    join(stubs, "uname"),
    '#!/bin/sh\ncase "$1" in -s) echo Darwin ;; -m) echo arm64 ;; esac\n',
  );
  executable(
    join(stubs, "cargo"),
    [
      "#!/bin/sh",
      'out="$(dirname "$(dirname "$0")")/workspace/target/release"',
      "for exe in alpha2 alpha2-host; do",
      '  printf "#!/bin/sh\\n" > "$out/$exe"',
      '  printf "%s\\n" "$RUSTFLAGS" | tr " " "\\n" | sed -n "s/^link-arg=-Wl,-rpath,//p" > "$out/$exe.rpaths"',
      "done",
      "",
    ].join("\n"),
  );
  executable(
    join(stubs, "install_name_tool"),
    '#!/bin/sh\n[ "$1" = -add_rpath ] || exit 1\nprintf "%s\\n" "$2" >> "$3.rpaths"\n',
  );
  executable(
    join(stubs, "otool"),
    [
      "#!/bin/sh",
      'if [ "$1" = -l ]; then',
      '  while read -r rpath; do printf "          cmd LC_RPATH\\n         path %s (offset 12)\\n" "$rpath"; done < "$2.rpaths"',
      "else",
      '  echo "$2:"',
      "fi",
      "",
    ].join("\n"),
  );
  executable(join(stubs, "codesign"), "#!/bin/sh\nexit 0\n");
  executable(
    join(stubs, "cp"),
    [
      "#!/bin/sh",
      '"$REAL_CP" "$@" || exit',
      "eval last=\\${$#}",
      'if [ $# -eq 2 ] && [ -f "$1.rpaths" ]; then "$REAL_CP" "$1.rpaths" "$last.rpaths"; fi',
      "",
    ].join("\n"),
  );
  /** @type {NodeJS.ProcessEnv} */
  const env = {
    ...process.env,
    PATH: `${stubs}:${process.env.PATH}`,
    REAL_CP: run("sh", ["-c", "command -v cp"]).stdout.trim(),
    ALPHA2_FFMPEG_CACHE: join(scratch, "cache"),
  };
  delete env.RUSTFLAGS;
  delete env.CARGO_BUILD_TARGET;
  const rpaths = (exe) =>
    read(
      join(
        ws,
        "target/alpha2-native-release",
        `alpha2-${version}-macos-arm64-bundled/bin/${exe}.rpaths`,
      ),
    )
      .trim()
      .split("\n");
  const toolchain = () =>
    read(
      join(
        ws,
        "target/alpha2-native-release",
        `alpha2-${version}-macos-arm64-bundled/compliance/TOOLCHAIN.txt`,
      ),
    );
  const crateLicenses = () =>
    read(
      join(
        ws,
        "target/alpha2-native-release",
        `alpha2-${version}-macos-arm64-bundled/licenses/rust-crate-licenses.md`,
      ),
    );
  return { ws, env, rpaths, toolchain, crateLicenses };
}

function read(path) {
  return readFileSync(path, "utf8");
}

test(
  "a macOS archive searches only its own lib/ for FFmpeg and records root ownership",
  { skip: process.platform === "win32" && "the packaging runs under POSIX sh" },
  () => {
    withScratch((scratch) => {
      const { ws, env, rpaths, toolchain, crateLicenses } =
        fakeMacRelease(scratch);
      const result = run(
        join(ws, "scripts/build-native-release.sh"),
        ["bundled", "macos-arm64"],
        { env },
      );
      assert.equal(result.status, 0, result.stderr);
      for (const exe of ["alpha2", "alpha2-host"])
        assert.deepEqual(rpaths(exe), ["@executable_path/../lib"]);
      assert.equal(toolchain(), "rustc 1.99.0 (stub)\nrelease: 1.99.0\n");
      assert.equal(crateLicenses(), "alpha2-native alpha2-host");
      assert.equal(
        read(
          join(
            ws,
            "target/alpha2-native-release",
            `alpha2-${version}-macos-arm64-bundled/share/alpha2/schema/reference/index.json`,
          ),
        ),
        '{"topics":[]}',
      );
    });
  },
);

function rewriteManifest(ws, values) {
  const path = join(ws, "release/ffmpeg-lgpl/manifest.toml");
  let text = read(path);
  for (const [key, value] of Object.entries(values)) {
    const line = new RegExp(`^${key} = .*$`, "m");
    assert.match(text, line, key);
    text = text.replace(line, `${key} = "${value}"`);
  }
  writeFileSync(path, text);
}

test(
  "SOURCE.md names the FFmpeg version, source and hash of the lock file",
  { skip: process.platform === "win32" && "the packaging runs under POSIX sh" },
  () => {
    withScratch((scratch) => {
      const { ws, env } = fakeMacRelease(scratch);
      rewriteManifest(ws, {
        ffmpeg_version: "9.0.1",
        source_url: "https://example.invalid/ffmpeg-9.0.1.tar.xz",
        source_sha256: "a".repeat(64),
      });
      const result = run(
        join(ws, "scripts/build-native-release.sh"),
        ["bundled", "macos-arm64"],
        { env },
      );
      assert.equal(result.status, 0, result.stderr);
      const source = read(
        join(
          ws,
          "target/alpha2-native-release",
          `alpha2-${version}-macos-arm64-bundled/compliance/SOURCE.md`,
        ),
      );
      assert.match(source, /against FFmpeg 9\.0\.1 from the pinned/);
      assert.match(
        source,
        /^- Upstream source: https:\/\/example\.invalid\/ffmpeg-9\.0\.1\.tar\.xz$/m,
      );
      assert.match(
        source,
        new RegExp(`^- Source SHA-256: ${"a".repeat(64)}$`, "m"),
      );
      assert.doesNotMatch(source, /ffmpeg\.org|7138d28c/);
    });
  },
);

test(
  "the build refuses a lock file without the FFmpeg source hash",
  { skip: process.platform === "win32" && "the packaging runs under POSIX sh" },
  () => {
    withScratch((scratch) => {
      const { ws, env } = fakeMacRelease(scratch);
      rewriteManifest(ws, { source_sha256: "" });
      const result = run(
        join(ws, "scripts/build-native-release.sh"),
        ["bundled", "macos-arm64"],
        { env },
      );
      assert.notEqual(result.status, 0);
      assert.match(
        result.stderr,
        /release\/ffmpeg-lgpl\/manifest\.toml has no source_sha256/,
      );
    });
  },
);

test(
  "release tarballs record root ownership",
  { skip: process.platform === "win32" && "the packaging runs under POSIX sh" },
  () => {
    withScratch((scratch) => {
      const { ws, env } = fakeMacRelease(scratch);
      const result = run(
        join(ws, "scripts/build-native-release.sh"),
        ["bundled", "macos-arm64"],
        { env },
      );
      assert.equal(result.status, 0, result.stderr);
      const archive = join(
        ws,
        "target/alpha2-native-release/archives",
        `alpha2-${version}-macos-arm64-bundled.tar.gz`,
      );
      const listing = run("tar", ["--numeric-owner", "-tvzf", archive]);
      assert.equal(listing.status, 0, listing.stderr);
      const owners = new Set(
        listing.stdout
          .trim()
          .split("\n")
          .map((line) => {
            // GNU tar prints "0/0"; bsdtar prints the uid and gid as two columns.
            const columns = line.trim().split(/\s+/);
            return columns[1].includes("/")
              ? columns[1]
              : `${columns[2]}/${columns[3]}`;
          }),
      );
      assert.deepEqual([...owners], ["0/0"]);
      assert.doesNotMatch(listing.stdout, /\/\._/);
    });
  },
);

test("the PE import check fails a load-time Media Foundation import", () => {
  withScratch((scratch) => {
    const { programFiles, env } = fakeGitBash(scratch);
    const dir = join(scratch, "bin");
    mkdirSync(dir);
    writeFileSync(join(dir, "alpha2.exe"), "");
    const readobj = join(programFiles, "LLVM/bin/llvm-readobj.exe");
    const checkPeImports = join(
      root,
      "release/ffmpeg-lgpl/check-pe-imports.sh",
    );
    for (const dll of ["MFPlat.DLL", "mf.dll", "MFReadWrite.dll"]) {
      fakeReadobj(readobj, dll);
      const result = script(checkPeImports, [dir], { env });
      assert.notEqual(result.status, 0, `${dll} passed`);
      assert.match(
        result.stderr,
        new RegExp(
          `alpha2\\.exe imports ${dll.toLowerCase().replace(".", "\\.")}, which is neither shipped`,
        ),
      );
    }
  });
});
