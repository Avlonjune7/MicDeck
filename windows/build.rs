#[cfg(windows)]
#[path = "src/glyph.rs"]
#[allow(dead_code)]
mod glyph;

fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        native::build();
    }
}

#[cfg(windows)]
mod native {
    use std::{
        env, fs,
        path::{Path, PathBuf},
        process::Command,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::Storage::Compression::*;

    fn embed(out: &Path, key: &str, file: &str, machine: Option<u16>) {
        println!("cargo:rerun-if-env-changed={key}");
        let mut packed = Vec::<u8>::new();
        if let Some(path) = env::var_os(key) {
            let path = PathBuf::from(path).canonicalize().expect("missing payload");
            println!("cargo:rerun-if-changed={}", path.display());
            let data = fs::read(path).unwrap();
            assert!(!data.is_empty() && data.len() < 64 * 1024 * 1024);
            if let Some(machine) = machine {
                assert!(
                    data.len() >= 64
                        && data.starts_with(b"\x7fELF\x02\x01\x01")
                        && matches!(u16::from_le_bytes([data[16], data[17]]), 2 | 3)
                        && data[18..20] == machine.to_le_bytes(),
                    "{key} must be a little-endian ELF64 executable for machine {machine}"
                );
            }
            let mut handle = null_mut();
            let mut written = 0;
            unsafe {
                assert_ne!(
                    CreateCompressor(COMPRESS_ALGORITHM_LZMS, null(), &mut handle),
                    0
                );
                Compress(
                    handle,
                    data.as_ptr().cast(),
                    data.len(),
                    null_mut(),
                    0,
                    &mut written,
                );
                assert!(written > 0);
                packed.resize(written, 0);
                let ok = Compress(
                    handle,
                    data.as_ptr().cast(),
                    data.len(),
                    packed.as_mut_ptr().cast(),
                    packed.len(),
                    &mut written,
                );
                CloseCompressor(handle);
                assert_ne!(ok, 0);
            }
            packed.truncate(written);
        }
        fs::write(out.join(file), packed).unwrap();
    }

    fn sdk() -> (PathBuf, PathBuf) {
        println!("cargo:rerun-if-env-changed=WindowsSdkDir");
        let root = env::var_os("WindowsSdkDir")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap()).join("Windows Kits/10")
            });
        let mut sdks = fs::read_dir(root.join("bin"))
            .expect("Install the Windows 10/11 SDK")
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| p.join("x64/rc.exe").is_file())
            .collect::<Vec<_>>();
        sdks.sort();
        let version = sdks.last().expect("Windows SDK x64 rc.exe not found");
        (
            version.join("x64/rc.exe"),
            root.join("Include").join(version.file_name().unwrap()),
        )
    }

    fn icon(color: [u8; 3], marked: bool) -> Vec<u8> {
        let sizes: &[usize] = if marked {
            &[32, 48, 64]
        } else {
            &[16, 20, 24, 32, 40, 48, 64, 96, 128]
        };
        let mut ico = vec![0, 0, 1, 0, sizes.len() as u8, 0];
        let mut images = Vec::new();
        for &n in sizes {
            let mut buf = Vec::new();
            for v in [40, n as u32, n as u32 * 2, 0x00200001, 0, 0, 0, 0, 0, 0] {
                buf.extend(v.to_le_bytes());
            }
            for row in super::glyph::pixels(n, color, marked)
                .chunks_exact(n * 4)
                .rev()
            {
                for px in row.as_chunks::<4>().0 {
                    buf.extend([px[2], px[1], px[0], px[3]]);
                }
            }
            buf.resize(buf.len() + n * n.div_ceil(32) * 4, 0);
            ico.extend([n as u8, n as u8, 0, 0, 1, 0, 32, 0]);
            ico.extend((buf.len() as u32).to_le_bytes());
            ico.extend(((6 + sizes.len() * 16 + images.len()) as u32).to_le_bytes());
            images.extend(buf);
        }
        ico.extend(images);
        ico
    }

    pub fn build() {
        println!("cargo:rerun-if-changed=resources");
        println!("cargo:rerun-if-changed=src/glyph.rs");
        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
        embed(&out, "MICDECK_RECEIVER", "receiver", Some(62));
        embed(&out, "MICDECK_RECEIVER_ARM64", "receiver-arm64", Some(183));
        embed(&out, "MICDECK_NOTICES", "notices", None);
        let mut constants = String::new();
        for line in include_str!("resources/ids.h").lines() {
            let fields: Vec<_> = line.split_whitespace().collect();
            if let ["#define", name, value] = &fields[..] {
                constants.push_str(&format!("pub const {name}: i32 = {value};\n"));
            }
        }
        fs::write(out.join("ids.rs"), constants).unwrap();
        let version = env!("CARGO_PKG_VERSION");
        fs::write(
            out.join("version.h"),
            format!(
                "#define MD_VERSION \"{version}\"\n#define MD_NUMERIC {},0\n",
                version.replace('.', ",")
            ),
        )
        .unwrap();
        use super::glyph::{BLUE, GREEN, RED};
        for (name, color, marked) in [
            ("micdeck", BLUE, false),
            ("muted", BLUE, true),
            ("live", GREEN, true),
            ("offline", RED, true),
        ] {
            fs::write(out.join(format!("{name}.ico")), icon(color, marked)).unwrap();
        }
        let (rc, include) = sdk();
        let res = out.join("micdeck.res");
        let mut c = Command::new(rc);
        for path in [include.join("um"), include.join("shared"), out] {
            c.arg("/I").arg(path);
        }
        assert!(
            c.args(["/nologo", "/c65001", "/fo"])
                .arg(&res)
                .arg("resources/dialog.rc")
                .status()
                .unwrap()
                .success()
        );
        println!("cargo:rustc-link-arg={}", res.display());
        println!("cargo:rustc-link-arg=/MANIFEST:NO");
    }
}
