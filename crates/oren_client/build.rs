//! Win32 icon and version resources for the graphical executable.

#[path = "build/icon.rs"]
mod icon;

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=build/icon.rs");
    println!("cargo::rerun-if-env-changed=WindowsSdkVerBinPath");
    println!("cargo::rerun-if-env-changed=ProgramFiles(x86)");
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" || env::var("CARGO_CFG_TARGET_ENV")? != "msvc"
    {
        return Ok(());
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo omitted OUT_DIR")?);
    let rc = resource_compiler(&env::var("HOST")?)?;
    let version = env::var("CARGO_PKG_VERSION")?;
    let number = [
        env::var("CARGO_PKG_VERSION_MAJOR")?.parse::<u16>()?,
        env::var("CARGO_PKG_VERSION_MINOR")?.parse::<u16>()?,
        env::var("CARGO_PKG_VERSION_PATCH")?.parse::<u16>()?,
    ];
    fs::write(out.join("oren-client.ico"), icon::encode())?;
    fs::write(
        out.join("oren-client.rc"),
        resource_source(&version, number),
    )?;
    let status = Command::new(rc)
        .current_dir(&out)
        .env("TEMP", &out)
        .env("TMP", &out)
        .args(["/nologo", "/x", "/fo", "oren-client.res", "oren-client.rc"])
        .status()?;
    if !status.success() {
        return Err(format!("the Windows SDK resource compiler failed: {status}").into());
    }
    let resource = out.join("oren-client.res");
    println!(
        "cargo::rustc-link-arg-bin=oren_client={}",
        resource.display()
    );
    Ok(())
}

fn resource_compiler(host: &str) -> io::Result<PathBuf> {
    let host_dir = if host.starts_with("x86_64-") {
        "x64"
    } else if host.starts_with("aarch64-") {
        "arm64"
    } else {
        "x86"
    };
    let executable = |bin: &Path| bin.join(host_dir).join("rc.exe");
    if let Some(bin) = env::var_os("WindowsSdkVerBinPath") {
        let compiler = executable(Path::new(&bin));
        if compiler.is_file() {
            return Ok(compiler);
        }
    }
    let kits = PathBuf::from(env::var_os("ProgramFiles(x86)").ok_or_else(missing_sdk)?)
        .join("Windows Kits/10/bin");
    fs::read_dir(kits)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let version = sdk_version(&entry.file_name().to_string_lossy())?;
            let compiler = executable(&entry.path());
            compiler.is_file().then_some((version, compiler))
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, compiler)| compiler)
        .ok_or_else(missing_sdk)
}

fn missing_sdk() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "Windows SDK resource compiler rc.exe is unavailable",
    )
}

fn sdk_version(name: &str) -> Option<[u16; 4]> {
    let mut parts = name.split('.');
    let version = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    parts.next().is_none().then_some(version)
}

fn resource_source(version: &str, [major, minor, patch]: [u16; 3]) -> Vec<u8> {
    let script = format!(
        r#"LANGUAGE 25, 1

1 ICON "oren-client.ico"

1 VERSIONINFO
 FILEVERSION {major},{minor},{patch},0
 PRODUCTVERSION {major},{minor},{patch},0
 FILEFLAGSMASK 0x3f
 FILEFLAGS 0
 FILEOS 0x40004L
 FILETYPE 1
 FILESUBTYPE 0
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "041904b0"
  BEGIN
   VALUE "FileDescription", "Оренбург Онлайн"
   VALUE "FileVersion", "{version}"
   VALUE "InternalName", "oren_client"
   VALUE "OriginalFilename", "oren_client.exe"
   VALUE "ProductName", "Оренбург Онлайн"
   VALUE "ProductVersion", "{version}"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x0419, 1200
 END
END
"#
    );
    std::iter::once(0xfeff_u16)
        .chain(script.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}
