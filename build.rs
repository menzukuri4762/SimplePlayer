use std::path::{Path, PathBuf};
use std::process::Command;

fn find_fxc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("FXC_EXE") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(rd) = std::fs::read_dir(kits) {
        let mut versions: Vec<PathBuf> = rd
            .filter_map(|e| e.ok().map(|e| e.path().join(r"x64\fxc.exe")))
            .filter(|p| p.is_file())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=shaders/liquid_glass.hlsl");
    println!("cargo:rerun-if-changed=shaders/fullscreen_vs.cso");
    println!("cargo:rerun-if-changed=shaders/blur_h_ps.cso");
    println!("cargo:rerun-if-changed=shaders/blur_v_ps.cso");
    println!("cargo:rerun-if-changed=shaders/blit_opaque_ps.cso");
    println!("cargo:rerun-if-changed=shaders/liquid_glass_ps.cso");
    println!("cargo:rerun-if-changed=shaders/empty_bg_ps.cso");
    println!("cargo:rerun-if-changed=shaders/image_blit_ps.cso");

    #[cfg(windows)]
    {
        // Recompile HLSL -> .cso automatically whenever liquid_glass.hlsl is newer than .cso
        if let Some(fxc) = find_fxc() {
            let hlsl = Path::new("shaders/liquid_glass.hlsl");
            let hlsl_mtime = std::fs::metadata(hlsl).and_then(|m| m.modified()).ok();
            let targets = [
                ("vs_4_0", "fullscreen_vs", "shaders/fullscreen_vs.cso"),
                ("ps_4_0", "blur_h_ps", "shaders/blur_h_ps.cso"),
                ("ps_4_0", "blur_v_ps", "shaders/blur_v_ps.cso"),
                ("ps_4_0", "blit_opaque_ps", "shaders/blit_opaque_ps.cso"),
                ("ps_4_0", "liquid_glass_ps", "shaders/liquid_glass_ps.cso"),
                ("ps_4_0", "empty_bg_ps", "shaders/empty_bg_ps.cso"),
                ("ps_4_0", "image_blit_ps", "shaders/image_blit_ps.cso"),
            ];
            for (profile, entry, out_file) in targets {
                let out_path = Path::new(out_file);
                let need_compile = match (
                    hlsl_mtime,
                    std::fs::metadata(out_path).and_then(|m| m.modified()).ok(),
                ) {
                    (Some(src_t), Some(dst_t)) => src_t > dst_t,
                    _ => true,
                };
                if need_compile {
                    let status = Command::new(&fxc)
                        .args(["/nologo", "/O3", "/WX", "/T", profile, "/E", entry, "/Fo", out_file])
                        .arg(hlsl)
                        .status()
                        .expect("Failed to launch fxc.exe");
                    assert!(status.success(), "fxc.exe failed compiling {} ({})", entry, profile);
                }
            }
        }

        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.set_manifest_file("assets/app.manifest");
        res.set("ProductName", "SimplePlayer");
        res.set("FileDescription", "SimplePlayer - Lightweight Media Player");
        res.set("CompanyName", "SimplePlayer");
        res.set("LegalCopyright", "SimplePlayer");
        res.compile().expect("Failed to compile Windows resources");
    }
}
