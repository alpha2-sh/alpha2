use super::*;

#[test]
fn include_directories_are_read_from_pkg_config_flags() {
    assert_eq!(
        flag_paths(b"-I/sdk/include -I/sdk/include/vulkan  -DNDEBUG\n", b"-I"),
        [
            PathBuf::from("/sdk/include"),
            PathBuf::from("/sdk/include/vulkan")
        ]
    );
}

#[test]
fn escaped_bytes_in_pkg_config_flags_are_part_of_the_path() {
    let output = b"-I/home/My\\ SDK/include -I/a(b)\\&c/include -I/\\\xeb\\\xac\\\xb8/include\n";
    assert_eq!(
        flag_paths(output, b"-I"),
        [
            PathBuf::from("/home/My SDK/include"),
            PathBuf::from("/a(b)&c/include"),
            PathBuf::from("/\u{bb38}/include"),
        ]
    );
    assert_eq!(
        flag_paths(b"-L/a(b)\\&c/lib -lavcodec\n", b"-L"),
        [PathBuf::from("/a(b)&c/lib")]
    );
}

/// SDK `.pc` files under a directory name that pkg-config escapes.
#[cfg(unix)]
fn sdk_under_an_escaped_path(name: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir()
        .join(format!(
            "alpha2-build-support-{name}-{}",
            std::process::id()
        ))
        .join("a(b)&c-\u{bb38}\u{c11c}");
    let pkgconfig = root.join("lib/pkgconfig");
    std::fs::create_dir_all(&pkgconfig).expect("directory");
    for library in ["libavcodec", "libavutil"] {
        std::fs::create_dir_all(root.join("include").join(library)).expect("directory");
        std::fs::write(root.join("include").join(library).join("version.h"), "").expect("header");
        std::fs::write(
            pkgconfig.join(format!("{library}.pc")),
            format!(
                "prefix=${{pcfiledir}}/../..\nlibdir=${{prefix}}/lib\n\
                     includedir=${{prefix}}/include\nName: {library}\nDescription: fixture\n\
                     Version: 1\nLibs: -L${{libdir}} -l{library}\nCflags: -I${{includedir}}\n"
            ),
        )
        .expect("pc file");
    }
    (root, pkgconfig)
}

#[test]
#[cfg(unix)]
fn headers_and_libdir_come_from_an_sdk_whose_path_pkg_config_escapes() {
    let (root, pkgconfig) = sdk_under_an_escaped_path("escaped");
    let cflags = pkg_config(
        Some(pkgconfig.as_os_str()),
        "--cflags-only-I",
        &["libavcodec", "libavutil"],
    )
    .expect("pkg-config");
    let libs = pkg_config(
        Some(pkgconfig.as_os_str()),
        "--libs-only-L",
        &["libavcodec"],
    )
    .expect("pkg-config");
    let includes = flag_paths(&cflags, b"-I");
    let libdirs = flag_paths(&libs, b"-L");
    let workspace = root.parent().expect("scratch").to_owned();
    let include_exists = includes.iter().all(|directory| directory.is_dir());
    let libdir_is_the_sdk = libdirs
        .first()
        .is_some_and(|libdir| libdir.canonicalize().ok() == root.join("lib").canonicalize().ok());
    std::fs::remove_dir_all(workspace).expect("cleanup");
    assert!(
        !includes.is_empty() && include_exists,
        "include directories {includes:?} from {:?}",
        String::from_utf8_lossy(&cflags)
    );
    assert!(
        libdir_is_the_sdk,
        "libdirs {libdirs:?} from {:?}",
        String::from_utf8_lossy(&libs)
    );
}

#[test]
#[cfg(unix)]
fn a_pkg_config_path_that_finds_libavcodec_elsewhere_is_refused() {
    let (root, pkgconfig) = sdk_under_an_escaped_path("fallthrough");
    let empty = root.join("lib");
    let mut both = empty.clone().into_os_string();
    both.push(":");
    both.push(&pkgconfig);
    let found = pc_file_dir(&both).expect("pkg-config finds the SDK");
    let through_both = found_outside(&both, &found);
    // The first entry alone has no libavcodec.pc.
    let through_empty = found_outside(empty.as_os_str(), &found);
    let named = found.canonicalize().ok() == pkgconfig.canonicalize().ok();
    std::fs::remove_dir_all(root.parent().expect("scratch")).expect("cleanup");
    assert!(named, "pkg-config read {found:?}");
    assert_eq!(through_both, None);
    assert!(
        through_empty.is_some_and(|message| message.contains("outside it")),
        "a path without the SDK was accepted"
    );
}

#[test]
fn pkg_config_variables_lose_their_escapes() {
    assert_eq!(
        unescape(b"/My\\ SDK/lib/pkgconfig"),
        b"/My SDK/lib/pkgconfig"
    );
    assert_eq!(unescape(b"/a\\\\b"), b"/a\\b");
}

#[test]
#[should_panic(expected = "no FFmpeg include directory has libavcodec/version.h")]
fn an_include_directory_without_the_headers_stops_the_build() {
    require_headers(&[PathBuf::from("/nonexistent/include")], &["libavcodec"]);
}

fn environment<'a>(pairs: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<String> + 'a {
    |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    }
}

#[test]
fn the_ffmpeg_is_found_in_rusty_ffmpegs_order_for_the_host() {
    let sdk = [
        ("FFMPEG_PKG_CONFIG_PATH", "/sdk/lib/pkgconfig"),
        ("FFMPEG_INCLUDE_DIR", "/sdk/include"),
        ("FFMPEG_LIBS_DIR", "/sdk/lib"),
    ];
    let prebuilt = FfmpegSource::Directories {
        libs: "/sdk/lib".into(),
        include: Some("/sdk/include".into()),
    };
    assert_eq!(
        ffmpeg_source(false, environment(&sdk)),
        FfmpegSource::PkgConfig(Some("/sdk/lib/pkgconfig".into()))
    );
    // On a Windows host rusty_ffmpeg never reads it.
    assert_eq!(ffmpeg_source(true, environment(&sdk)), prebuilt);
    assert_eq!(ffmpeg_source(false, environment(&sdk[1..])), prebuilt);
    assert_eq!(
        ffmpeg_source(true, environment(&sdk[..2])),
        FfmpegSource::Unset
    );
    // An include directory alone does not choose what is linked.
    assert_eq!(
        ffmpeg_source(false, environment(&sdk[1..2])),
        FfmpegSource::PkgConfig(None)
    );
    let dll = [
        ("FFMPEG_DLL_PATH", "/dll/bin/avcodec-62.dll"),
        ("FFMPEG_PKG_CONFIG_PATH", "/sdk/lib/pkgconfig"),
        ("FFMPEG_INCLUDE_DIR", "/dll/include"),
    ];
    for windows_host in [false, true] {
        assert_eq!(
            ffmpeg_source(windows_host, environment(&dll)),
            FfmpegSource::Directories {
                libs: "/dll/bin".into(),
                include: Some("/dll/include".into())
            }
        );
    }
}

#[test]
fn the_rpath_follows_prebuilt_libraries() {
    assert_eq!(
        ffmpeg_libdir(FfmpegSource::Directories {
            libs: "/sdk/lib".into(),
            include: None
        }),
        Some(PathBuf::from("/sdk/lib"))
    );
    assert_eq!(ffmpeg_libdir(FfmpegSource::Unset), None);
}

#[test]
fn external_headers_are_searched_without_their_warnings() {
    let directories = [PathBuf::from("/sdk/include")];
    assert_eq!(
        external_include_flags(&directories, ExternalStyle::Isystem),
        [OsString::from("-isystem"), OsString::from("/sdk/include")]
    );
    assert_eq!(
        external_include_flags(&directories, ExternalStyle::Msvc),
        [
            OsString::from("/external:I/sdk/include"),
            OsString::from("/external:W0")
        ]
    );
    assert_eq!(
        external_include_flags(&directories, ExternalStyle::ClangCl),
        [OsString::from("/external:I/sdk/include")]
    );
    assert_eq!(
        external_include_flags(&[], ExternalStyle::Msvc),
        [] as [std::ffi::OsString; 0]
    );
}

#[test]
fn an_msvc_compile_failure_names_the_windows_sdk_floor() {
    assert!(toolchain_floor(ExternalStyle::Msvc).contains("Windows SDK 10.0.20348.0"));
    assert_eq!(toolchain_floor(ExternalStyle::Isystem), "");
    assert_eq!(toolchain_floor(ExternalStyle::ClangCl), "");
}

#[test]
fn only_macos_gets_a_development_rpath() {
    assert!(wants_dev_rpath("macos", ""));
    assert!(!wants_dev_rpath("linux", ""));
    assert!(!wants_dev_rpath("windows", ""));
}

#[test]
fn an_rpath_the_caller_chose_is_kept() {
    // Cargo separates encoded flags with 0x1f.
    let release = "-C\u{1f}link-arg=-Wl,-rpath,@executable_path/../lib";
    assert!(!wants_dev_rpath("macos", release));
    assert!(wants_dev_rpath("macos", "-C\u{1f}opt-level=3"));
}

#[test]
fn the_guarded_majors_are_the_pinned_sdk_libraries() {
    let manifest = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../release/ffmpeg-lgpl/manifest.toml"),
    )
    .expect("the pinned SDK manifest");
    for library in [
        format!("\"libavutil.so.{FFMPEG_AVUTIL_MAJOR}\""),
        format!("\"libavcodec.so.{FFMPEG_AVCODEC_MAJOR}\""),
        format!("\"avutil-{FFMPEG_AVUTIL_MAJOR}.dll\""),
        format!("\"avcodec-{FFMPEG_AVCODEC_MAJOR}.dll\""),
    ] {
        assert!(
            manifest.contains(&library),
            "the pinned SDK manifest does not ship {library}"
        );
    }
}

#[test]
fn version_headers_are_found_under_each_include_directory() {
    let root = std::env::temp_dir().join(format!(
        "alpha2-build-support-headers-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(root.join("libavutil")).expect("directory");
    std::fs::write(root.join("libavutil/version.h"), "").expect("header");
    let found = ffmpeg_version_headers(std::slice::from_ref(&root));
    std::fs::remove_dir_all(&root).expect("cleanup");
    assert_eq!(found, [root.join("libavutil/version.h")]);
}

#[test]
#[cfg(unix)]
fn the_libdir_is_searched_through_a_link_in_out_dir() {
    let root = std::env::temp_dir().join(format!("alpha2-libdir-link-{}", std::process::id()));
    let (out, sdk, other) = (
        root.join("out"),
        root.join("sdk/lib"),
        root.join("other/lib"),
    );
    for directory in [&out, &sdk, &other] {
        std::fs::create_dir_all(directory).expect("directory");
    }
    std::fs::write(sdk.join("libavcodec.so"), "").expect("library");
    std::os::unix::fs::symlink(&other, out.join("ffmpeg-lib")).expect("stale link");
    for _ in 0..2 {
        let link = libdir_link(&out, &sdk).expect("link");
        assert!(link.starts_with(&out), "{}", link.display());
        assert!(link.join("libavcodec.so").is_file());
        std::fs::remove_file(&link).expect("link");
        std::fs::create_dir(&link).expect("directory");
    }
    assert!(libdir_link(&out, &root.join("missing")).is_err());
    std::fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn the_directive_is_a_linker_argument_for_this_package() {
    assert_eq!(
        rpath_directives(Path::new("/sdk/lib")),
        ["cargo:rustc-link-arg=-Wl,-rpath,/sdk/lib"]
    );
    // `-Wl,` would split this one at the comma.
    assert_eq!(
        rpath_directives(Path::new("/a,b/My SDK/lib")),
        [
            "cargo:rustc-link-arg=-Xlinker",
            "cargo:rustc-link-arg=-rpath",
            "cargo:rustc-link-arg=-Xlinker",
            "cargo:rustc-link-arg=/a,b/My SDK/lib",
        ]
    );
}

#[test]
fn rejected_triples_take_the_clang_spelling() {
    assert_eq!(
        clang_target_override("aarch64-apple-ios-sim", environment(&[])).as_deref(),
        Some("arm64-apple-ios-simulator")
    );
    assert_eq!(
        clang_target_override("x86_64-apple-ios-sim", environment(&[])).as_deref(),
        Some("x86_64-apple-ios-simulator")
    );
    assert_eq!(
        clang_target_override("aarch64-linux-android", environment(&[])).as_deref(),
        Some("aarch64-linux-android29")
    );
    assert_eq!(
        clang_target_override("aarch64-apple-ios", environment(&[])),
        None
    );
    assert_eq!(
        clang_target_override("x86_64-unknown-linux-gnu", environment(&[])),
        None
    );
}

#[test]
fn the_android_api_level_comes_from_the_toolchain() {
    let level =
        |pairs: &[(&str, &str)]| android_api_level("aarch64-linux-android", environment(pairs));
    assert_eq!(level(&[]), MIN_ANDROID_API_LEVEL);
    assert_eq!(level(&[("ANDROID_PLATFORM", "android-31")]), 31);
    assert_eq!(
        level(&[("_CARGO_NDK_LINK_TARGET", "--target=aarch64-linux-android33")]),
        33
    );
    assert_eq!(
        level(&[(
            "CC_aarch64_linux_android",
            "/ndk/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android30-clang"
        )]),
        30
    );
    // A compiler without a level in its name falls back.
    assert_eq!(level(&[("TARGET_CC", "clang")]), MIN_ANDROID_API_LEVEL);
    assert_eq!(
        android_api_level(
            "armv7-linux-androideabi",
            environment(&[(
                "CFLAGS_armv7-linux-androideabi",
                "--target=armv7a-linux-androideabi34 -O2"
            )])
        ),
        34
    );
}

fn cached_sdk_includes(tag: &str) -> Vec<PathBuf> {
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cache = std::env::var_os("ALPHA2_FFMPEG_CACHE")
        .map_or_else(|| workspace.join("target/ffmpeg-sdk-cache"), PathBuf::from);
    let Ok(releases) = std::fs::read_dir(&cache) else {
        return Vec::new();
    };
    releases
        .flatten()
        .filter(|release| release.file_name() == tag)
        .filter_map(|release| std::fs::read_dir(release.path().join("sdk")).ok())
        .flat_map(|targets| {
            targets
                .flatten()
                .map(|target| target.path().join("include"))
        })
        .filter(|include| include.join("libavutil/version.h").is_file())
        .collect()
}

fn written_sdk_include(
    scratch: &std::path::Path,
    avutil: (u32, u32, u32),
    avcodec_major: u32,
) -> PathBuf {
    let (major, minor, micro) = avutil;
    let include = scratch.join(format!("{major}.{minor}.{micro}-{avcodec_major}"));
    for (header, text) in [
        (
            "libavutil/version.h",
            format!(
                "#define AV_VERSION_INT(a, b, c) ((a) << 16 | (b) << 8 | (c))\n\
                 #define LIBAVUTIL_VERSION_MAJOR {major}\n\
                 #define LIBAVUTIL_VERSION_INT AV_VERSION_INT({major}, {minor}, {micro})\n"
            ),
        ),
        (
            "libavcodec/version_major.h",
            format!("#define LIBAVCODEC_VERSION_MAJOR {avcodec_major}\n"),
        ),
    ] {
        let header = include.join(header);
        std::fs::create_dir_all(header.parent().expect("a library")).expect("directory");
        std::fs::write(header, text).expect("header");
    }
    include
}

fn guard_compiles(
    scratch: &std::path::Path,
    include: &std::path::Path,
) -> Option<Result<(), String>> {
    let source = scratch.join("guard.c");
    std::fs::write(&source, "#include \"alpha2_ffmpeg_version.h\"\n").expect("source");
    let guard = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ffmpeg-bridge/include");
    let compiler = std::env::var("CC").unwrap_or_else(|_| "cc".to_owned());
    std::process::Command::new(compiler)
        .arg("-fsyntax-only")
        .arg(format!(
            "-DALPHA2_FFMPEG_AVUTIL_MAJOR={FFMPEG_AVUTIL_MAJOR}"
        ))
        .arg(format!(
            "-DALPHA2_FFMPEG_AVCODEC_MAJOR={FFMPEG_AVCODEC_MAJOR}"
        ))
        .arg("-I")
        .arg(guard)
        .arg("-I")
        .arg(include)
        .arg(&source)
        .output()
        .ok()
        .map(|output| {
            if output.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&output.stderr).into_owned())
            }
        })
}

#[test]
fn the_version_guard_takes_only_headers_of_the_pinned_majors() {
    let scratch = alpha2_test_support::scratch_dir("version-guard");
    let first_with_the_layouts = (FFMPEG_AVUTIL_MAJOR, 13, 100);
    let of_ffmpeg_8_0 = (60, 8, 100);
    for (avutil, avcodec_major, taken) in [
        (first_with_the_layouts, FFMPEG_AVCODEC_MAJOR, true),
        (of_ffmpeg_8_0, FFMPEG_AVCODEC_MAJOR, false),
        (
            (FFMPEG_AVUTIL_MAJOR + 1, 13, 100),
            FFMPEG_AVCODEC_MAJOR,
            false,
        ),
        (first_with_the_layouts, FFMPEG_AVCODEC_MAJOR + 1, false),
    ] {
        let include = written_sdk_include(&scratch, avutil, avcodec_major);
        let Some(compiled) = guard_compiles(&scratch, &include) else {
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::CCompiler,
                "no C compiler for the version guard"
            );
            return;
        };
        assert_eq!(compiled.is_ok(), taken, "{}", include.display());
        if let Err(refusal) = compiled {
            assert!(
                refusal.contains("FFmpeg 8.1 or a later 8.x release"),
                "{refusal}"
            );
        }
    }
    let manifest = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../release/ffmpeg-lgpl/manifest.toml"),
    )
    .expect("the pinned SDK manifest");
    let pinned = manifest
        .lines()
        .find_map(|line| line.strip_prefix("release_tag = \""))
        .and_then(|tag| tag.strip_suffix('"'))
        .expect("a release tag");
    for include in cached_sdk_includes(pinned) {
        assert_eq!(
            guard_compiles(&scratch, &include),
            Some(Ok(())),
            "{}",
            include.display()
        );
    }
}
