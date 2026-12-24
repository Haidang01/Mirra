use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[path = "../mirra-window/src/icon_art.rs"]
mod icon_art;

fn parse_pe_version(pkg_ver: &str) -> (u16, u16, u16) {
    let core = pkg_ver.split(['-', '+']).next().unwrap_or("").trim();
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        panic!(
            "Invalid CARGO_PKG_VERSION '{pkg_ver}': expected SemVer MAJOR.MINOR.PATCH for Windows VERSIONINFO"
        );
    }
    let parse_part = |s: &str, label: &str| -> u16 {
        s.parse::<u16>().unwrap_or_else(|e| {
            panic!(
                "Invalid {label} component '{s}' in CARGO_PKG_VERSION '{pkg_ver}' (must fit u16): {e}"
            )
        })
    };
    (
        parse_part(parts[0], "MAJOR"),
        parse_part(parts[1], "MINOR"),
        parse_part(parts[2], "PATCH"),
    )
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../mirra-window/src/icon_art.rs");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ENV");
    println!("cargo:rerun-if-env-changed=MIRRA_EXPORT_ICO_PATH");
    println!("cargo:rerun-if-env-changed=MIRRA_WINDRES");
    println!("cargo:rerun-if-env-changed=MIRRA_RC");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let pkg_ver = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION must be set by Cargo");
    let (v_maj, v_min, v_pat) = parse_pe_version(&pkg_ver);
    let file_ver_comma = format!("{v_maj},{v_min},{v_pat},0");
    let file_ver_dot = format!("{v_maj}.{v_min}.{v_pat}.0");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let ico_path = out_dir.join("mirra.ico");
    let rc_path = out_dir.join("mirra.rc");

    // 32-bit BMP-encoded Windows ICO (zero external crates)
    let ico_bytes = build_windows_ico(&[16, 20, 24, 32, 48, 64, 128, 256]);
    fs::write(&ico_path, &ico_bytes).unwrap_or_else(|e| {
        panic!(
            "Failed to write Windows icon to {}: {e}",
            ico_path.display()
        )
    });

    if let Ok(export_ico) = env::var("MIRRA_EXPORT_ICO_PATH") {
        let trimmed = export_ico.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap_or_else(|e| {
                    panic!(
                        "Failed to create parent directory for MIRRA_EXPORT_ICO_PATH ({}): {e}",
                        parent.display()
                    )
                });
            }
            fs::write(&p, &ico_bytes).unwrap_or_else(|e| {
                panic!(
                    "Failed to export Windows icon to MIRRA_EXPORT_ICO_PATH ({}): {e}",
                    p.display()
                )
            });
        }
    }

    // Use relative filename "mirra.ico" and execute the resource compiler with current_dir = OUT_DIR
    // so accented Unicode characters and spaces in workspace/target paths never corrupt RC parsing.
    let rc_content = format!(
        r#"1 ICON "mirra.ico"

1 VERSIONINFO
FILEVERSION {file_ver_comma}
PRODUCTVERSION {file_ver_comma}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Mirra\0"
            VALUE "FileDescription", "Mirra\0"
            VALUE "FileVersion", "{file_ver_dot}\0"
            VALUE "InternalName", "mirra\0"
            VALUE "LegalCopyright", "MIT or Apache-2.0, see LICENSE-MIT and LICENSE-APACHE\0"
            VALUE "OriginalFilename", "mirra.exe\0"
            VALUE "ProductName", "Mirra\0"
            VALUE "ProductVersion", "{pkg_ver}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );
    fs::write(&rc_path, rc_content)
        .unwrap_or_else(|e| panic!("Failed to write RC script to {}: {e}", rc_path.display()));

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    match target_env.as_str() {
        "gnu" => {
            let windres = env::var_os("MIRRA_WINDRES")
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "windres".into());
            let res_obj = out_dir.join("mirra_res.o");
            let output = Command::new(&windres)
                .current_dir(&out_dir)
                .args(["mirra.rc", "-O", "coff", "-o", "mirra_res.o"])
                .output()
                .unwrap_or_else(|e| {
                    panic!(
                        "Failed to execute GNU resource compiler {:?} (set MIRRA_WINDRES or install MinGW binutils): {e}",
                        windres
                    )
                });
            if !output.status.success() {
                panic!(
                    "GNU windres failed with status {}:\nstdout: {}\nstderr: {}",
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            let meta = fs::metadata(&res_obj).unwrap_or_else(|e| {
                panic!(
                    "GNU windres succeeded but output object {} is missing: {e}",
                    res_obj.display()
                )
            });
            if meta.len() == 0 {
                panic!(
                    "GNU windres produced an empty resource object at {}",
                    res_obj.display()
                );
            }
            println!("cargo:rustc-link-arg={}", res_obj.display());
        }
        "msvc" => {
            let rc_tool = env::var_os("MIRRA_RC")
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "rc.exe".into());
            let res_file = out_dir.join("mirra_res.res");
            let output = Command::new(&rc_tool)
                .current_dir(&out_dir)
                .args(["/nologo", "/fo", "mirra_res.res", "mirra.rc"])
                .output()
                .unwrap_or_else(|e| {
                    panic!(
                        "Failed to execute MSVC resource compiler {:?} (set MIRRA_RC or install Windows SDK): {e}",
                        rc_tool
                    )
                });
            if !output.status.success() {
                panic!(
                    "MSVC rc.exe failed with status {}:\nstdout: {}\nstderr: {}",
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            let meta = fs::metadata(&res_file).unwrap_or_else(|e| {
                panic!(
                    "MSVC rc.exe succeeded but output resource {} is missing: {e}",
                    res_file.display()
                )
            });
            if meta.len() == 0 {
                panic!(
                    "MSVC rc.exe produced an empty resource file at {}",
                    res_file.display()
                );
            }
            println!("cargo:rustc-link-arg={}", res_file.display());
        }
        other => {
            panic!(
                "Unsupported Windows CARGO_CFG_TARGET_ENV '{other}' for Windows resource compilation (expected 'gnu' or 'msvc')"
            );
        }
    }
}

/// Builds a valid standard Windows ICO containing 32-bit BGRA DIB images (supported by every
/// Windows version from XP through Windows 11 with zero external encoder dependencies).
fn build_windows_ico(sizes: &[u32]) -> Vec<u8> {
    let mut images: Vec<(u32, Vec<u8>)> = sizes
        .iter()
        .map(|&s| (s, build_dib_bgra_image(s)))
        .collect();

    let count = images.len() as u16;
    let mut out = Vec::new();
    // ICONDIR header (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (ICO)
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + (images.len() as u32) * 16;
    for (s, dib) in &images {
        let dim = if *s >= 256 { 0u8 } else { *s as u8 };
        out.push(dim); // width
        out.push(dim); // height
        out.push(0); // color count
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bit count
        out.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += dib.len() as u32;
    }

    for (_, dib) in images.drain(..) {
        out.extend_from_slice(&dib);
    }
    out
}

fn build_dib_bgra_image(size: u32) -> Vec<u8> {
    let rgba = icon_art::render(size);
    let mask_row_bytes = size.div_ceil(32) * 4;
    let mask_size = (mask_row_bytes * size) as usize;
    let pixel_bytes = (size * size * 4) as usize;

    let mut dib = Vec::with_capacity(40 + pixel_bytes + mask_size);
    // BITMAPINFOHEADER (40 bytes) — height is 2*size (XOR + AND masks)
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(size as i32).to_le_bytes());
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up BGRA rows
    for y in (0..size).rev() {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            dib.push(rgba[idx + 2]); // B
            dib.push(rgba[idx + 1]); // G
            dib.push(rgba[idx]); // R
            dib.push(rgba[idx + 3]); // A
        }
    }

    // AND mask (all 0 = rely on 32-bit alpha channel)
    dib.resize(dib.len() + mask_size, 0u8);
    dib
}
