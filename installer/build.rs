use std::path::Path;

/// One installer crate builds the setup for either app:
/// PUIRKLE_PRODUCT=cd (default) → Puirkle CD Burner, PUIRKLE_PRODUCT=usb → Puirkle USB Music.
struct Product {
    name: &'static str,
    id: &'static str,
    exe: &'static str,
    tagline: &'static str,
    ico: &'static str,
    png: &'static str,
    version: &'static str,
}

fn main() {
    println!("cargo:rerun-if-env-changed=PUIRKLE_PRODUCT");
    let usb = std::env::var("PUIRKLE_PRODUCT").is_ok_and(|p| p == "usb");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let version_of = |toml: &str| -> &'static str {
        let text = std::fs::read_to_string(root.join(toml)).unwrap();
        let v = text.lines().find_map(|l| l.strip_prefix("version = \"")).unwrap().trim_end_matches('"').to_string();
        Box::leak(v.into_boxed_str())
    };
    println!("cargo:rerun-if-changed=../Cargo.toml");
    println!("cargo:rerun-if-changed=../usb/Cargo.toml");
    let p = if usb {
        Product {
            name: "Puirkle USB Music",
            id: "PuirkleUSBMusic",
            exe: "puirkle-usb-music.exe",
            tagline: "Paste YouTube links, sort them into folders, copy them to a USB drive.",
            ico: "../branding/usb-app.ico",
            png: "branding/usb-icon-256.png",
            version: version_of("usb/Cargo.toml"),
        }
    } else {
        Product {
            name: "Puirkle CD Burner",
            id: "PuirkleCDBurner",
            exe: "puirkle-cd-burner.exe",
            tagline: "Paste YouTube links, burn a CD. Ready in a few seconds.",
            ico: "../branding/app.ico",
            png: "branding/icon-256.png",
            version: version_of("Cargo.toml"),
        }
    };

    // The installer carries the finished app inside it.
    let app = root.join("target").join("release").join(p.exe);
    println!("cargo:rerun-if-changed={}", app.display());
    println!("cargo:rerun-if-changed={}", p.ico);
    if !app.is_file() {
        panic!("Build the app first: cargo build --release  (or run build-installer.ps1)");
    }
    println!("cargo:rustc-env=PUIRKLE_APP_EXE={}", app.display());
    println!("cargo:rustc-env=PUIRKLE_NAME={}", p.name);
    println!("cargo:rustc-env=PUIRKLE_ID={}", p.id);
    println!("cargo:rustc-env=PUIRKLE_TAGLINE={}", p.tagline);
    println!("cargo:rustc-env=PUIRKLE_ICON_PNG={}", root.join(p.png).display());
    println!("cargo:rustc-env=PUIRKLE_VERSION={}", p.version);

    winresource::WindowsResource::new()
        .set_icon(p.ico)
        .set("ProductName", p.name)
        .set("ProductVersion", p.version)
        .set("CompanyName", "Puirkle")
        .set("LegalCopyright", "© 2026 Puirkle")
        .set("FileDescription", &format!("{} Setup", p.name))
        // asInvoker: no UAC prompt. Without this, Windows auto-elevates any exe named "Setup".
        .set_manifest(
            r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
    <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
  </windowsSettings></application>
</assembly>"#,
        )
        .compile()
        .expect("embedding the icon failed (needs rc.exe from the Windows SDK)");
}
