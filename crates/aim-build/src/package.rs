//! Package the macOS host built by `cargo aim build host angle moltenvk`.
//! Images and user data are separate aimctl inputs.
use crate::hash;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

const PROGRAMS: &[&str] = &[
    "aimctl",
    "aim-apps",
    "aim-binderd",
    "aim-cts-owner",
    "aim-data-cohort",
    "aim-display",
    "aim-lock-holder",
    "aim-package-parse",
    "aim-package-sign",
    "aim-pty-holder",
    "guest-init",
    "linux-run",
];

// The standalone Metal build's runtime dependencies. Never sweep the build
// directories into the archive: they can contain SDK inputs and local files.
const ANGLE: &[&str] = &[
    "libEGL.dylib",
    "libGLESv2.dylib",
    "lib_angle_libperfetto.dylib",
    "libc++_chrome.dylib",
    "libchrome_zlib.dylib",
    "libthird_party_abseil-cpp_absl.dylib",
    "libthird_party_protobuf_protobuf_full_and_lite_library.dylib",
];

fn run(command: &mut Command) -> io::Result<()> {
    let status = command.status()?;
    if !status.success() {
        return Err(io::Error::other(format!("{command:?}: {status}")));
    }
    Ok(())
}

fn install(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst.parent().unwrap())?;
    fs::copy(src, dst).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", src.display())))?;
    Ok(())
}

fn binary(src: &Path, dst: &Path) -> io::Result<()> {
    install(src, dst)?;
    run(Command::new("lipo")
        .arg(dst)
        .args(["-verify_arch", "arm64"]))?;
    run(Command::new("codesign")
        .args(["--verify", "--strict"])
        .arg(dst))
}

fn archive(kit: &Path, output: &Path) -> io::Result<()> {
    fs::write(kit.join("SHA256SUMS"), hash::manifest(kit)?)?;
    let file = fs::File::create_new(output)?;
    let result = run(Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .args(["-czf", "-", "-C"])
        .arg(kit)
        .arg(".")
        .stdout(file));
    if result.is_err() {
        fs::remove_file(output)?;
    }
    result
}

pub fn macos(output: &Path) -> io::Result<()> {
    let kit = aim_paths::Scratch::new("aim-runtime");
    let root = aim_paths::root();
    for name in PROGRAMS {
        binary(&aim_paths::host_bin(name), &kit.join("bin").join(name))?;
    }
    for name in ANGLE {
        binary(
            &aim_paths::angle().join(name),
            &kit.join("graphics/angle").join(name),
        )?;
    }
    binary(
        &aim_paths::moltenvk().join("libMoltenVK.dylib"),
        &kit.join("graphics/moltenvk/libMoltenVK.dylib"),
    )?;
    for name in ["LICENSE", "NOTICE", "THIRD_PARTY_NOTICES.md"] {
        install(&root.join(name), &kit.join(name))?;
    }
    install(
        &aim_paths::angle_source().join("LICENSE"),
        &kit.join("licenses/ANGLE"),
    )?;
    install(
        &aim_paths::moltenvk().join("LICENSE"),
        &kit.join("licenses/MoltenVK"),
    )?;
    let tracked = Command::new("git")
        .current_dir(root)
        .args(["ls-files", "-z", "licensing"])
        .output()?;
    if !tracked.status.success() || tracked.stdout.is_empty() {
        return Err(io::Error::other(
            "could not enumerate the tracked license files",
        ));
    }
    for name in tracked.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(std::ffi::OsStr::from_bytes(name));
        install(
            &root.join(path),
            &kit.join("licenses/aim")
                .join(path.strip_prefix("licensing").unwrap()),
        )?;
    }
    run(Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "HEAD"])
        .stdout(fs::File::create_new(kit.join("SOURCE_REVISION"))?))?;
    archive(&kit, output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_survives_relocation_and_never_overwrites_a_release() {
        let scratch = aim_paths::Scratch::new("aim-package");
        let kit = scratch.join("kit");
        fs::create_dir_all(kit.join("bin")).unwrap();
        fs::write(kit.join("bin/aimctl"), b"program").unwrap();
        let file = scratch.join("runtime.tar.gz");
        archive(&kit, &file).unwrap();
        fs::remove_dir_all(&kit).unwrap();
        run(Command::new("tar")
            .arg("-xzf")
            .arg(&file)
            .arg("-C")
            .arg(&*scratch))
        .unwrap();
        assert_eq!(
            fs::read_to_string(scratch.join("SHA256SUMS")).unwrap(),
            format!("{}  ./bin/aimctl\n", hash::sha256(b"program"))
        );
        let before = hash::sha256_file(&file).unwrap();
        fs::create_dir(&kit).unwrap();
        assert_eq!(
            archive(&kit, &file).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(hash::sha256_file(&file).unwrap(), before);
    }
}
